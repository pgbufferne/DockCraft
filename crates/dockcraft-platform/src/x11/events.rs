//! Thread d'événements : une connexion dédiée écoute les `PropertyNotify`, coalesce les rafales
//! (une fenêtre de terminal qui change de titre 30 fois/s ne doit pas relancer toute l'UI) et
//! n'émet un instantané que s'il diffère du précédent.

use std::{
    collections::HashSet,
    sync::{Arc, mpsc::Sender},
    time::Duration,
};

use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        randr::{self, ConnectionExt as _},
        xproto::{ChangeWindowAttributesAux, ConnectionExt as _, EventMask},
    },
    rust_connection::RustConnection,
};

use super::{Inner, atoms::Atoms};
use crate::backend::{BackendError, BackendEvent, DesktopSnapshot, Result, WakeFn};

/// Délai de coalescence après le premier événement d'une rafale.
const DEBOUNCE: Duration = Duration::from_millis(25);

pub(super) fn spawn(inner: Arc<Inner>, tx: Sender<BackendEvent>, wake: WakeFn) -> Result<()> {
    // La connexion d'écoute est ouverte ici pour remonter l'erreur à l'appelant.
    let (conn, screen_num) = RustConnection::connect(None)?;
    let root = conn.setup().roots[screen_num].root;
    conn.change_window_attributes(root, &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE))?;
    if conn.randr_select_input(root, randr::NotifyMask::SCREEN_CHANGE).is_err() {
        tracing::debug!("RandR indisponible : pas de notification de changement d'écran");
    }
    conn.flush()?;

    std::thread::Builder::new()
        .name("dockcraft-x11-events".into())
        .spawn(move || {
            if let Err(e) = run(&inner, &conn, root, &tx, &wake) {
                tracing::error!("flux d'événements X11 arrêté: {e}");
            }
        })
        .map_err(BackendError::from)?;
    Ok(())
}

/// Propriété d'une fenêtre cliente dont le changement peut modifier ce que le Dock affiche.
fn client_prop_matters(a: &Atoms, atom: u32) -> bool {
    use x11rb::protocol::xproto::AtomEnum as E;
    [a._NET_WM_NAME, a._NET_WM_STATE, a._NET_WM_DESKTOP, a._GTK_APPLICATION_ID, E::WM_NAME.into(), E::WM_CLASS.into(), E::WM_HINTS.into()].contains(&atom)
}

fn run(inner: &Inner, conn: &RustConnection, root: u32, tx: &Sender<BackendEvent>, wake: &WakeFn) -> Result<()> {
    let a = &inner.atoms;
    let mut watched: HashSet<u32> = HashSet::new();
    let mut last: Option<DesktopSnapshot> = None;
    let mut dirty = true; // instantané initial

    loop {
        if dirty {
            dirty = false;
            match inner.snapshot() {
                Ok(snap) => {
                    // S'abonne aux nouvelles fenêtres, oublie les disparues.
                    let live: HashSet<u32> = snap.windows.iter().map(|w| w.id.0 as u32).collect();
                    for &w in live.difference(&watched.clone()) {
                        // Une fenêtre déjà détruite renverra une erreur asynchrone, ignorée plus bas.
                        let _ = conn.change_window_attributes(w, &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE));
                    }
                    watched = live;
                    conn.flush().map_err(BackendError::from)?;
                    if last.as_ref() != Some(&snap) {
                        last = Some(snap.clone());
                        if tx.send(BackendEvent::Snapshot(snap)).is_err() {
                            return Ok(()); // l'UI est fermée
                        }
                        wake();
                    }
                }
                Err(e) => tracing::warn!("instantané X11 impossible: {e}"),
            }
        }

        let mut screen_changed = false;
        let mut handle = |ev: Event| match ev {
            Event::PropertyNotify(p) => {
                dirty |= if p.window == root { p.atom == a._NET_CLIENT_LIST || p.atom == a._NET_ACTIVE_WINDOW } else { client_prop_matters(a, p.atom) };
            }
            Event::RandrScreenChangeNotify(_) => screen_changed = true,
            Event::Error(e) => tracing::trace!("erreur X11 asynchrone ignorée: {e:?}"),
            _ => {}
        };
        handle(conn.wait_for_event().map_err(BackendError::from)?);
        // Rafale : on attend un instant, puis on vide la file avant de relire quoi que ce soit.
        std::thread::sleep(DEBOUNCE);
        while let Some(ev) = conn.poll_for_event().map_err(BackendError::from)? {
            handle(ev);
        }
        if screen_changed {
            if tx.send(BackendEvent::ScreenChanged).is_err() {
                return Ok(());
            }
            wake();
        }
    }
}
