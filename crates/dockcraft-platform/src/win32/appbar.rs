//! Réservation d'espace : AppBar (`SHAppBarMessage`), l'équivalent des struts EWMH.
//!
//! Le trait `DesktopBackend` transmet un `StrutReservation` (mesuré depuis le bord de l'écran
//! virtuel, comme sous X11). On en retrouve ici le bord et l'épaisseur *depuis le bord du moniteur*,
//! que demande l'AppBar : c'est l'inverse exact de `StrutReservation::for_edge`, avec la
//! convention de `screen::screen_info` pour la taille de l'écran virtuel.

use std::{mem::size_of, sync::Mutex};

use windows::Win32::{
    Foundation::{HWND, RECT},
    UI::Shell::{APPBARDATA, SHAppBarMessage},
};

use super::{Inner, hwnd, id_of, lock, screen};
use crate::backend::{BackendError, Result, StrutReservation};

const ABM_NEW: u32 = 0;
const ABM_REMOVE: u32 = 1;
const ABM_QUERYPOS: u32 = 2;
const ABM_SETPOS: u32 = 3;
const ABE_LEFT: u32 = 0;
const ABE_TOP: u32 = 1;
const ABE_RIGHT: u32 = 2;
const ABE_BOTTOM: u32 = 3;

/// Bande à réserver pour une fenêtre.
#[derive(Clone, Copy)]
pub(super) struct Band {
    window: u64,
    edge: u32,
    thickness: i32,
    mon: RECT,
}

/// Dernière demande en attente et fenêtre enregistrée. Le verrou n'est jamais tenu pendant `SHAppBarMessage` :
/// cet appel attend le shell et peut traiter des messages entrants, donc revenir dans `reserve_space`.
pub(super) struct Queue<T> {
    pending: Option<T>,
    busy: bool,
    registered: Option<u64>,
}

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self { pending: None, busy: false, registered: None }
    }
}

impl<T> Queue<T> {
    /// Fenêtre encore enregistrée, à retirer à la destruction du backend.
    pub(super) fn take_registered(&mut self) -> Option<u64> {
        self.registered.take()
    }
}

/// Applique les demandes une à une, hors verrou. Si une application est déjà en cours (autre thread ou
/// réentrance), la demande est laissée à celle-ci et l'appel rend `Ok` ; seule la plus récente compte.
fn submit<T>(queue: &Mutex<Queue<T>>, request: T, mut apply: impl FnMut(&mut Option<u64>, T) -> Result<()>) -> Result<()> {
    {
        let mut q = lock(queue);
        q.pending = Some(request);
        if q.busy {
            return Ok(());
        }
        q.busy = true;
    }
    let mut result = Ok(());
    loop {
        let (next, mut registered) = {
            let mut q = lock(queue);
            let Some(next) = q.pending.take() else {
                q.busy = false;
                return result;
            };
            (next, q.registered)
        };
        result = apply(&mut registered, next);
        lock(queue).registered = registered;
    }
}

/// État de l'AppBar dans `Inner` ; une demande `None` libère la bande.
pub(super) type State = Queue<Option<Band>>;

fn data(hwnd: HWND, edge: u32, rc: RECT) -> APPBARDATA {
    APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: hwnd, uEdge: edge, rc, ..Default::default() }
}

pub(super) fn remove(hwnd: HWND) {
    let mut d = data(hwnd, ABE_BOTTOM, RECT::default());
    // SAFETY : `d` est valide pendant l'appel.
    unsafe { SHAppBarMessage(ABM_REMOVE, &mut d) };
}

/// Bord et épaisseur (en pixels depuis le bord du moniteur) correspondant à la réservation.
fn edge_and_thickness(s: &StrutReservation, mon: &RECT, size: (u32, u32)) -> Option<(u32, u32)> {
    let from_origin = |v: i32| v.max(0) as u32;
    if s.left > 0 {
        Some((ABE_LEFT, s.left.saturating_sub(from_origin(mon.left))))
    } else if s.right > 0 {
        Some((ABE_RIGHT, s.right.saturating_sub(size.0.saturating_sub(from_origin(mon.right)))))
    } else if s.top > 0 {
        Some((ABE_TOP, s.top.saturating_sub(from_origin(mon.top))))
    } else if s.bottom > 0 {
        Some((ABE_BOTTOM, s.bottom.saturating_sub(size.1.saturating_sub(from_origin(mon.bottom)))))
    } else {
        None
    }
}

impl Inner {
    /// `Some` : (ré)enregistre la fenêtre comme AppBar et réserve la bande ; `None` : libère.
    pub(super) fn reserve_space(&self, window: u64, strut: Option<StrutReservation>) -> Result<()> {
        if super::disabled("appbar") {
            return Ok(());
        }
        let h = hwnd(window);
        let wanted = strut.and_then(|s| {
            let mon = screen::monitor_rect_of(h)?;
            let size = screen::screen_info().ok()?.size;
            let (edge, t) = edge_and_thickness(&s, &mon, size).filter(|(_, t)| *t > 0)?;
            tracing::debug!("AppBar : bord {edge}, épaisseur {t}px, moniteur ({},{})-({},{}), strut reçu {s:?}", mon.left, mon.top, mon.right, mon.bottom);
            Some(Band { window: id_of(h), edge, thickness: t as i32, mon })
        });
        submit(&self.appbar, wanted, apply)
    }
}

/// Aligne le shell sur la demande. Appelée sans aucun verrou tenu.
fn apply(registered: &mut Option<u64>, wanted: Option<Band>) -> Result<()> {
    let Some(Band { window, edge, thickness, mon }) = wanted else {
        if let Some(w) = registered.take() {
            remove(hwnd(w));
        }
        return Ok(());
    };
    let h = hwnd(window);

    if *registered != Some(window) {
        // Fenêtre recréée par l'UI : l'ancienne AppBar garderait sa bande réservée si on ne la retirait pas.
        if let Some(old) = registered.take() {
            remove(hwnd(old));
        }
        let mut d = data(h, edge, RECT::default());
        // SAFETY : `d` est valide pendant l'appel.
        if unsafe { SHAppBarMessage(ABM_NEW, &mut d) } == 0 {
            return Err(BackendError::Protocol("ABM_NEW refusé par le shell".into()));
        }
        *registered = Some(window);
    }

    // Bande demandée le long du bord du moniteur…
    let mut rc = mon;
    match edge {
        ABE_LEFT => rc.right = rc.left + thickness,
        ABE_RIGHT => rc.left = rc.right - thickness,
        ABE_TOP => rc.bottom = rc.top + thickness,
        _ => rc.top = rc.bottom - thickness,
    }

    // `ABM_QUERYPOS` décale la bande pour ne pas recouvrir la barre des tâches Windows (ou une autre
    // AppBar) : le Dock serait alors réservé *au-dessus* de la barre des tâches alors que l'UI le
    // dessine au ras du moniteur, d'où un grand vide sous les fenêtres maximisées. On ne s'en sert
    // donc que pour le diagnostic et on valide la bande exacte (celle que l'UI dessine).
    let mut probe = data(h, edge, rc);
    // SAFETY : `probe` est valide pendant l'appel.
    unsafe { SHAppBarMessage(ABM_QUERYPOS, &mut probe) };
    if probe.rc != rc {
        tracing::debug!(
            "AppBar : le shell proposait ({},{})-({},{}) au lieu de ({},{})-({},{}) (barre des tâches ?) ; bande exacte conservée",
            probe.rc.left,
            probe.rc.top,
            probe.rc.right,
            probe.rc.bottom,
            rc.left,
            rc.top,
            rc.right,
            rc.bottom
        );
    }

    let mut d = data(h, edge, rc);
    // SAFETY : `d` est valide pendant l'appel.
    unsafe { SHAppBarMessage(ABM_SETPOS, &mut d) };

    // Ce que le shell réserve réellement (zone de travail) : à comparer à la hauteur visible du Dock.
    if let Some(work) = screen::work_rect_of(h) {
        tracing::debug!(
            "AppBar : zone de travail ({},{})-({},{}) ; réservé par le shell : haut {}px, bas {}px, gauche {}px, droite {}px",
            work.left,
            work.top,
            work.right,
            work.bottom,
            work.top - mon.top,
            mon.bottom - work.bottom,
            work.left - mon.left,
            mon.right - work.right
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reentrant_request_is_applied_after_the_current_one_without_the_lock() {
        let queue = Mutex::new(Queue::<u64>::default());
        let mut seen = Vec::new();
        submit(&queue, 1, |registered, v| {
            assert!(queue.try_lock().is_ok(), "verrou tenu pendant l'application");
            *registered = Some(v);
            seen.push(v);
            if v == 1 {
                // Deux demandes arrivent pendant l'appel au shell : seule la dernière est appliquée.
                submit(&queue, 2, |_, _| unreachable!())?;
                submit(&queue, 3, |_, _| unreachable!())?;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, [1, 3]);
        let mut q = lock(&queue);
        assert!(!q.busy);
        assert_eq!(q.take_registered(), Some(3));
    }
}
