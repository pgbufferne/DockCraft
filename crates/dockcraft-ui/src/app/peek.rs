//! Aperçu en direct (« peek ») : quelle fenêtre afficher pendant le survol du popup, et laquelle restaurer ensuite.

use std::time::{Duration, Instant};

use dockcraft_core::WindowId;

/// Anti-rebond : un survol plus court (balayage rapide) n'active rien.
const DEBOUNCE: Duration = Duration::from_millis(80);

/// Délai avant restauration quand plus rien n'est survolé : évite de clignoter entre deux cartes voisines.
const LEAVE_GRACE: Duration = Duration::from_millis(100);

/// Appels au gestionnaire de fenêtres demandés par le Peek ; appliqués dans l'ordre des champs.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Switch {
    pub minimize: Option<WindowId>,
    /// Empilement d'avant l'aperçu à rétablir (bas → haut) ; vide si la plateforme ne l'expose pas.
    pub stack: Vec<WindowId>,
    /// Repli quand `stack` est vide : origine réactivée juste avant `activate`.
    pub restack: Option<WindowId>,
    pub activate: Option<WindowId>,
}

#[derive(Debug, Default)]
pub(super) struct Peek {
    /// Fenêtre active avant le premier aperçu.
    origin: Option<WindowId>,
    /// Dernière fenêtre activée par l'aperçu ; `None` : aucun aperçu en cours.
    shown: Option<WindowId>,
    /// `shown` était minimisée avant l'aperçu : elle devra le redevenir.
    shown_was_minimized: bool,
    /// Fenêtre survolée en attente de la fin de l'anti-rebond.
    pending: Option<(WindowId, Instant)>,
    /// Depuis quand plus aucune carte n'est survolée.
    left_at: Option<Instant>,
    /// Empilement relevé avant la première activation.
    initial_stack: Vec<WindowId>,
}

impl Peek {
    /// À appeler à chaque image tant que le popup est ouvert. `stacking` n'est lu qu'au début d'un aperçu.
    pub(super) fn hover(&mut self, hovered: Option<WindowId>, active: Option<WindowId>, is_minimized: impl Fn(WindowId) -> bool, stacking: impl FnOnce() -> Vec<WindowId>, now: Instant) -> Switch {
        let Some(id) = hovered else {
            self.pending = None;
            return self.leave(now);
        };
        self.left_at = None;
        // Retour sur la fenêtre d'origine : fin immédiate de l'aperçu, sans anti-rebond ni nouvel aperçu.
        if self.shown.is_some() && self.origin == Some(id) {
            return self.cancel();
        }
        if self.shown == Some(id) {
            self.pending = None;
            return Switch::default();
        }
        match self.pending {
            Some((pending, since)) if pending == id => {
                if now.duration_since(since) < DEBOUNCE {
                    return Switch::default();
                }
            }
            _ => {
                self.pending = Some((id, now));
                return Switch::default();
            }
        }
        self.pending = None;
        if self.shown.is_none() {
            if active == Some(id) {
                return Switch::default(); // déjà au premier plan : rien à mémoriser
            }
            self.origin = active;
            self.initial_stack = stacking();
        }
        // En changeant de carte, l'aperçu précédent retrouve son état et repasse derrière l'origine.
        let stack = if self.shown.is_some() { self.initial_stack.clone() } else { Vec::new() };
        let restack = self.shown.and(self.origin);
        let minimize = self.shown.filter(|_| self.shown_was_minimized);
        self.shown = Some(id);
        self.shown_was_minimized = is_minimized(id);
        Switch { minimize, stack, restack, activate: Some(id) }
    }

    fn leave(&mut self, now: Instant) -> Switch {
        if self.shown.is_none() {
            return Switch::default();
        }
        let left_at = *self.left_at.get_or_insert(now);
        if now.duration_since(left_at) < LEAVE_GRACE { Switch::default() } else { self.cancel() }
    }

    /// L'utilisateur a choisi (clic sur le Dock ou à l'extérieur) : ce qui est affiché reste en place.
    pub(super) fn commit(&mut self) {
        *self = Self::default();
    }

    /// Clic sur une carte : `id` passe au premier plan ; une autre fenêtre prévisualisée repasse derrière l'origine.
    pub(super) fn select(&mut self, id: WindowId) -> Switch {
        let other = self.shown.filter(|shown| *shown != id);
        let minimize = other.filter(|_| self.shown_was_minimized);
        let restack = self.origin.filter(|origin| other.is_some_and(|shown| shown != *origin) && *origin != id);
        let stack = std::mem::take(&mut self.initial_stack);
        self.commit();
        Switch { minimize, stack, restack, activate: Some(id) }
    }

    /// Fin de l'aperçu sans sélection : tout revient à l'état initial.
    pub(super) fn cancel(&mut self) -> Switch {
        let Self { origin, shown, shown_was_minimized, initial_stack, .. } = std::mem::take(self);
        let Some(shown) = shown else { return Switch::default() };
        Switch { minimize: shown_was_minimized.then_some(shown), stack: initial_stack, restack: None, activate: origin.filter(|id| *id != shown) }
    }

    /// Fenêtre dont la fermeture est demandée : ne plus la restaurer ni la minimiser.
    pub(super) fn forget(&mut self, id: WindowId) {
        self.initial_stack.retain(|w| *w != id);
        if self.origin == Some(id) {
            self.origin = None;
        }
        if self.shown == Some(id) {
            self.shown_was_minimized = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: WindowId = WindowId(1);
    const B: WindowId = WindowId(2);
    const C: WindowId = WindowId(3);
    /// Seule fenêtre minimisée des scénarios.
    const M: WindowId = WindowId(4);

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn switch(minimize: Option<WindowId>, activate: Option<WindowId>) -> Switch {
        Switch { minimize, restack: None, activate, ..Switch::default() }
    }

    fn hover(peek: &mut Peek, id: Option<WindowId>, t: Instant) -> Switch {
        peek.hover(id, Some(A), |w| w == M, Vec::new, t)
    }

    #[test]
    fn hovering_the_origin_cancels_at_once() {
        let (mut peek, t) = (Peek::default(), Instant::now());
        settle(&mut peek, M, t);
        assert_eq!(hover(&mut peek, Some(A), t + ms(500)), switch(Some(M), Some(A)));
        assert_eq!(peek.cancel(), Switch::default());
    }

    #[test]
    fn the_initial_stack_is_restored_on_every_exit() {
        let (mut peek, t) = (Peek::default(), Instant::now());
        let stack = vec![C, B, A];
        let start = |peek: &mut Peek, t: Instant| {
            peek.hover(Some(B), Some(A), |_| false, || stack.clone(), t);
            peek.hover(Some(B), Some(A), |_| false, || stack.clone(), t + DEBOUNCE)
        };
        // Première activation : rien à rétablir.
        assert!(start(&mut peek, t).stack.is_empty());
        // Changement de carte : le relevé initial, sans en reprendre un nouveau.
        peek.hover(Some(C), Some(B), |_| false, || unreachable!(), t + ms(500));
        assert_eq!(peek.hover(Some(C), Some(B), |_| false, || unreachable!(), t + ms(600)).stack, stack);
        assert_eq!(peek.select(C).stack, stack);
        start(&mut peek, t);
        peek.forget(C);
        assert_eq!(peek.cancel().stack, vec![B, A]);
        assert!(peek.cancel().stack.is_empty());
    }

    /// Survole `id` à partir de `t`, assez longtemps pour passer l'anti-rebond.
    fn settle(peek: &mut Peek, id: WindowId, t: Instant) -> Switch {
        assert_eq!(hover(peek, Some(id), t), Switch::default());
        hover(peek, Some(id), t + DEBOUNCE)
    }

    #[test]
    fn fast_sweep_activates_nothing() {
        let (mut peek, t) = (Peek::default(), Instant::now());
        assert_eq!(hover(&mut peek, Some(B), t), Switch::default());
        assert_eq!(hover(&mut peek, Some(C), t + ms(40)), Switch::default());
        assert_eq!(hover(&mut peek, None, t + ms(900)), Switch::default());
    }

    #[test]
    fn leaving_restores_after_the_grace_delay() {
        let (mut peek, t) = (Peek::default(), Instant::now());
        assert_eq!(settle(&mut peek, M, t), switch(None, Some(M)));
        let left = t + ms(1000);
        assert_eq!(hover(&mut peek, None, left), Switch::default());
        assert_eq!(hover(&mut peek, None, left + ms(99)), Switch::default());
        assert_eq!(hover(&mut peek, None, left + LEAVE_GRACE), switch(Some(M), Some(A)));
        assert_eq!(peek.cancel(), Switch::default());
    }

    #[test]
    fn a_short_gap_between_cards_restores_nothing() {
        let (mut peek, t) = (Peek::default(), Instant::now());
        settle(&mut peek, B, t);
        assert_eq!(hover(&mut peek, None, t + ms(1000)), Switch::default());
        assert_eq!(settle(&mut peek, C, t + ms(1050)), Switch { minimize: None, stack: Vec::new(), restack: Some(A), activate: Some(C) });
        assert_eq!(peek.cancel(), switch(None, Some(A)));
    }

    #[test]
    fn leaving_right_after_activation_still_restores_quickly() {
        let (mut peek, t) = (Peek::default(), Instant::now());
        settle(&mut peek, B, t);
        let left = t + DEBOUNCE + ms(10);
        assert_eq!(hover(&mut peek, None, left), Switch::default());
        assert_eq!(hover(&mut peek, None, left + LEAVE_GRACE), switch(None, Some(A)));
    }

    #[test]
    fn switching_cards_restacks_and_reminimizes_the_previous_one() {
        let (mut peek, t) = (Peek::default(), Instant::now());
        settle(&mut peek, M, t);
        assert_eq!(settle(&mut peek, B, t + ms(500)), Switch { minimize: Some(M), stack: Vec::new(), restack: Some(A), activate: Some(B) });
        assert_eq!(peek.cancel(), switch(None, Some(A)));
    }

    #[test]
    fn selecting_the_previewed_window_only_activates_it() {
        let (mut peek, t) = (Peek::default(), Instant::now());
        settle(&mut peek, M, t);
        assert_eq!(peek.select(M), switch(None, Some(M)));
        assert_eq!(peek.cancel(), Switch::default());
    }

    #[test]
    fn selecting_another_window_puts_the_origin_back_first() {
        let (mut peek, t) = (Peek::default(), Instant::now());
        settle(&mut peek, B, t);
        assert_eq!(peek.select(C), Switch { minimize: None, stack: Vec::new(), restack: Some(A), activate: Some(C) });
        settle(&mut peek, M, t);
        assert_eq!(peek.select(B), Switch { minimize: Some(M), stack: Vec::new(), restack: Some(A), activate: Some(B) });
        settle(&mut peek, B, t);
        assert_eq!(peek.select(A), switch(None, Some(A)));
        assert_eq!(peek.select(C), switch(None, Some(C)));
    }

    #[test]
    fn closed_windows_are_neither_minimized_nor_restored() {
        let (mut peek, t) = (Peek::default(), Instant::now());
        settle(&mut peek, M, t);
        peek.forget(M);
        assert_eq!(peek.cancel(), switch(None, Some(A)));
        settle(&mut peek, B, t);
        peek.forget(A);
        assert_eq!(peek.cancel(), Switch::default());
    }

    #[test]
    fn hovering_the_active_window_starts_no_session() {
        let (mut peek, t) = (Peek::default(), Instant::now());
        assert_eq!(settle(&mut peek, A, t), Switch::default());
        assert_eq!(peek.cancel(), Switch::default());
    }
}
