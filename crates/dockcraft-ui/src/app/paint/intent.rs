//! Intention de survol : passer de l'icône aux miniatures sans que l'icône voisine, traversée en biais, prenne la place.
//!
//! Aperçu ouvert, une autre icône ne le remplace qu'après [`SWITCH_DELAY`] **sans mouvement vers l'aperçu** : tant que le
//! pointeur s'en approche, le délai repart de zéro (le « triangle » des sous-menus de macOS). Un pointeur arrêté, ou qui
//! longe le Dock, change donc d'aperçu après le délai.

use std::time::{Duration, Instant};

use dockcraft_core::DockPosition;
use egui::{Pos2, Rect, Vec2};

pub(crate) const SWITCH_DELAY: Duration = Duration::from_millis(100);
/// Délai sur le haut de l'icône voisine, que l'on frôle en montant en biais vers les miniatures.
pub(crate) const UPPER_DELAY: Duration = Duration::from_millis(700);
/// Part de l'icône voisine, côté aperçu, considérée comme ce « haut ».
const UPPER_PART: f32 = 0.45;
/// En deçà, un déplacement est un tremblement : le point de départ n'avance pas, les mouvements lents s'additionnent.
const MIN_MOVE: f32 = 2.0;
/// Élargit l'aperçu visé de part et d'autre (points).
const SIDE_MARGIN: f32 = 16.0;
/// Pente minimale vers l'aperçu (≈ 14°) : longer le Dock avec un léger tremblement n'est pas « viser ».
const MIN_SLOPE: f32 = 0.25;

#[derive(Debug, Default)]
pub(crate) struct HoverIntent {
    from: Option<Pos2>,
    pending: Option<(String, Instant)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Intent {
    /// Garder l'aperçu ouvert.
    Hold,
    /// Laisser le comportement ordinaire : nouvel aperçu, ou fermeture après le délai de grâce.
    Pass,
}

impl HoverIntent {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// Le pointeur est sur l'icône de l'aperçu : rien en attente, et le prochain trajet part d'ici.
    pub(crate) fn restart(&mut self, pointer: Option<Pos2>) {
        *self = Self { from: pointer, pending: None };
    }

    /// `other` : icône survolée ayant des fenêtres, différente de celle de l'aperçu — sa clé, et `true` si le pointeur
    /// est sur sa partie haute (voir [`in_upper_part`]). `preview` est dans le même repère que `pointer`.
    pub(crate) fn step(&mut self, pointer: Option<Pos2>, other: Option<(&str, bool)>, preview: Rect, edge: DockPosition, now: Instant) -> Intent {
        let heading = match (self.from, pointer) {
            (Some(from), Some(to)) if (to - from).length() >= MIN_MOVE => {
                self.from = Some(to);
                heads_towards(from, to, preview, edge)
            }
            // Premier point, ou pointeur sorti du Dock : pas de trajet à juger.
            (None, to) | (_, to @ None) => {
                self.from = to;
                false
            }
            _ => false,
        };
        let Some((key, upper)) = other else {
            self.pending = None;
            return if heading { Intent::Hold } else { Intent::Pass };
        };
        let since = match &self.pending {
            Some((pending, since)) if pending == key && !heading => *since,
            _ => now,
        };
        if now.duration_since(since) >= if upper { UPPER_DELAY } else { SWITCH_DELAY } {
            self.pending = None;
            return Intent::Pass;
        }
        self.pending = Some((key.to_owned(), since));
        Intent::Hold
    }
}

/// Le pointeur est-il sur la partie de `icon` tournée vers l'aperçu (ou au-delà) ?
pub(crate) fn in_upper_part(pointer: Pos2, icon: Rect, edge: DockPosition) -> bool {
    match edge {
        DockPosition::Bottom => pointer.y < icon.top() + icon.height() * UPPER_PART,
        DockPosition::Top => pointer.y > icon.bottom() - icon.height() * UPPER_PART,
        DockPosition::Left => pointer.x > icon.right() - icon.width() * UPPER_PART,
        DockPosition::Right => pointer.x < icon.left() + icon.width() * UPPER_PART,
    }
}

/// Le déplacement `from → to` vise-t-il l'aperçu, c'est-à-dire reste-t-il dans l'angle sous lequel `from` le voit ?
fn heads_towards(from: Pos2, to: Pos2, preview: Rect, edge: DockPosition) -> bool {
    // `inward` : sens qui va du Dock vers l'aperçu ; `past` : `from` a déjà franchi le bord de l'aperçu côté Dock (le haut
    // agrandi d'une icône le dépasse), et un déplacement de côté suffit alors à l'atteindre.
    let (target, inward, past) = match edge {
        DockPosition::Bottom => (preview.expand2(Vec2::new(SIDE_MARGIN, 0.0)), Vec2::new(0.0, -1.0), from.y <= preview.bottom()),
        DockPosition::Top => (preview.expand2(Vec2::new(SIDE_MARGIN, 0.0)), Vec2::new(0.0, 1.0), from.y >= preview.top()),
        DockPosition::Left => (preview.expand2(Vec2::new(0.0, SIDE_MARGIN)), Vec2::new(1.0, 0.0), from.x >= preview.left()),
        DockPosition::Right => (preview.expand2(Vec2::new(0.0, SIDE_MARGIN)), Vec2::new(-1.0, 0.0), from.x <= preview.right()),
    };
    if target.contains(from) {
        return true;
    }
    let step = to - from;
    let towards = step.dot(inward);
    let along = (step - inward * towards).length();
    if !past && (towards <= 0.0 || towards < MIN_SLOPE * along) {
        return false;
    }
    // Angles des quatre coins et du déplacement, comptés depuis la direction du centre (vu de dehors : moins d'un demi-tour).
    let axis = target.center() - from;
    let angle = |v: Vec2| (axis.x * v.y - axis.y * v.x).atan2(axis.dot(v));
    let corners = [target.left_top(), target.right_top(), target.left_bottom(), target.right_bottom()].map(|p| angle(p - from));
    let step = angle(step);
    corners.iter().any(|&a| a <= step) && corners.iter().any(|&a| a >= step)
}

#[cfg(test)]
mod tests {
    use egui::pos2;

    use super::*;

    /// Dock en bas : trois miniatures au-dessus d'une icône centrée en x = 500.
    fn preview() -> Rect {
        Rect::from_min_max(pos2(200.0, 700.0), pos2(800.0, 880.0))
    }

    /// Rejoue un trajet (une position toutes les `every`) au-dessus de l'icône voisine « b ».
    fn replay(points: &[(f32, f32)], every: Duration) -> Vec<Intent> {
        let (mut intent, start) = (HoverIntent::default(), Instant::now());
        points.iter().enumerate().map(|(i, &(x, y))| intent.step(Some(pos2(x, y)), Some(("b", false)), preview(), DockPosition::Bottom, start + every * i as u32)).collect()
    }

    #[test]
    fn moving_diagonally_towards_the_preview_never_switches_even_slowly() {
        let path: Vec<_> = (0..12).map(|i| (540.0 + i as f32 * 6.0, 940.0 - i as f32 * 5.0)).collect();
        assert!(replay(&path, SWITCH_DELAY).iter().all(|i| *i == Intent::Hold));
    }

    #[test]
    fn resting_on_the_neighbour_switches_after_the_delay() {
        let out = replay(&[(560.0, 940.0); 3], SWITCH_DELAY / 2);
        assert_eq!(out, [Intent::Hold, Intent::Hold, Intent::Pass]);
    }

    #[test]
    fn sliding_along_the_dock_switches_after_the_delay() {
        let out = replay(&[(540.0, 940.0), (550.0, 939.0), (560.0, 940.0), (570.0, 940.0)], SWITCH_DELAY / 2);
        assert!(out.contains(&Intent::Pass));
    }

    #[test]
    fn without_a_neighbour_only_an_approach_holds_the_preview() {
        let (mut intent, now) = (HoverIntent::default(), Instant::now());
        let mut step = |x, y| intent.step(Some(pos2(x, y)), None, preview(), DockPosition::Bottom, now);
        assert_eq!(step(500.0, 940.0), Intent::Pass);
        assert_eq!(step(504.0, 920.0), Intent::Hold);
        assert_eq!(step(504.0, 940.0), Intent::Pass, "on redescend");
    }

    #[test]
    fn regression_above_the_preview_bottom_edge_moving_towards_it_holds() {
        // Une seule miniature ; le haut agrandi de l'icône voisine dépasse le bord bas de l'aperçu (y = 880).
        let narrow = Rect::from_min_max(pos2(394.0, 700.0), pos2(606.0, 880.0));
        let (mut intent, start) = (HoverIntent::default(), Instant::now());
        let out: Vec<_> =
            (0..6).map(|i| intent.step(Some(pos2(660.0 - i as f32 * 6.0, 872.0 - i as f32 * 5.0)), Some(("b", true)), narrow, DockPosition::Bottom, start + Duration::from_millis(100 * i))).collect();
        assert!(out.iter().all(|i| *i == Intent::Hold), "{out:?}");
    }

    #[test]
    fn the_upper_part_of_the_neighbour_waits_longer() {
        let (mut intent, start) = (HoverIntent::default(), Instant::now());
        let mut at = |ms| intent.step(Some(pos2(660.0, 870.0)), Some(("b", true)), preview(), DockPosition::Bottom, start + Duration::from_millis(ms));
        assert_eq!([at(0), at(400), at(700)], [Intent::Hold, Intent::Hold, Intent::Pass]);
        let icon = Rect::from_min_max(pos2(600.0, 860.0), pos2(700.0, 960.0));
        assert!(in_upper_part(pos2(650.0, 880.0), icon, DockPosition::Bottom));
        assert!(!in_upper_part(pos2(650.0, 930.0), icon, DockPosition::Bottom));
    }

    #[test]
    fn every_dock_edge_recognises_an_approach() {
        let r = Rect::from_min_max(pos2(100.0, 100.0), pos2(300.0, 300.0));
        for (edge, from, to) in [
            (DockPosition::Bottom, pos2(200.0, 350.0), pos2(210.0, 330.0)),
            (DockPosition::Top, pos2(200.0, 50.0), pos2(210.0, 70.0)),
            (DockPosition::Left, pos2(50.0, 200.0), pos2(70.0, 210.0)),
            (DockPosition::Right, pos2(350.0, 200.0), pos2(330.0, 210.0)),
        ] {
            assert!(heads_towards(from, to, r, edge), "{edge:?}");
            assert!(!heads_towards(to, from, r, edge), "{edge:?} en s'éloignant");
        }
    }
}
