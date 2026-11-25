//! Thread d'événements : `SetWinEventHook` (hors contexte) + boucle de messages.
//!
//! Les rappels ne font que réveiller la boucle (`PostThreadMessageW`) ; celle-ci attend un instant
//! pour coalescer les rafales, relit un instantané complet et ne l'émet que s'il diffère du précédent.
//! Un minuteur d'une seconde surveille aussi la géométrie des moniteurs (pas de fenêtre pour
//! recevoir `WM_DISPLAYCHANGE`).

use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, AtomicUsize, Ordering},
        mpsc::Sender,
    },
    time::Duration,
};

use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::{
            GetMessageW, MSG, PM_NOREMOVE, PM_REMOVE, PeekMessageW, PostThreadMessageW, SetTimer, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_TIMER, WM_USER,
        },
    },
};

use super::{Inner, hwnd, screen, toplevel::visible_frame};
use dockcraft_core::PxRect;

use crate::backend::{BackendError, BackendEvent, DesktopSnapshot, Result, ScreenInfo, WakeFn};

/// Délai de coalescence après le premier événement d'une rafale.
const DEBOUNCE: Duration = Duration::from_millis(25);

const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
const EVENT_SYSTEM_MINIMIZESTART: u32 = 0x0016;
const EVENT_SYSTEM_MINIMIZEEND: u32 = 0x0017;
const EVENT_OBJECT_CREATE: u32 = 0x8000;
const EVENT_OBJECT_HIDE: u32 = 0x8003; // couvre CREATE, DESTROY, SHOW, HIDE
const EVENT_OBJECT_LOCATIONCHANGE: u32 = 0x800B;
const EVENT_OBJECT_NAMECHANGE: u32 = 0x800C;
const EVENT_OBJECT_CLOAKED: u32 = 0x8017;
const EVENT_OBJECT_UNCLOAKED: u32 = 0x8018;
const OBJID_WINDOW: i32 = 0;
const CHILDID_SELF: i32 = 0;

/// Fil qui exécute la boucle de messages (cible des `PostThreadMessageW` du rappel).
static HOOK_THREAD: AtomicU32 = AtomicU32::new(0);
/// Fenêtre active (HWND) dont on suit les déplacements ; 0 = aucune. Mis à jour après chaque instantané.
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
/// Message « la fenêtre active a bougé » (le `WM_APP` simple signifie « relire les fenêtres »).
const WM_GEOM: u32 = WM_APP + 1;

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, hwnd: HWND, id_object: i32, id_child: i32, _thread: u32, _time: u32) {
    // Seules les fenêtres elles-mêmes comptent (pas leurs éléments internes, curseur, etc.).
    if id_object != OBJID_WINDOW || id_child != CHILDID_SELF || hwnd.0.is_null() {
        return;
    }
    let message = if event == EVENT_OBJECT_LOCATIONCHANGE {
        // Très fréquent (toute fenêtre qui bouge) : on ne réagit qu'à la fenêtre active.
        if hwnd.0 as usize != ACTIVE.load(Ordering::Relaxed) {
            return;
        }
        WM_GEOM
    } else {
        WM_APP
    };
    let t = HOOK_THREAD.load(Ordering::Relaxed);
    if t != 0 {
        // SAFETY : appel Win32 sans pointeur ; l'échec (file pleine) est sans conséquence.
        let _ = unsafe { PostThreadMessageW(t, message, WPARAM(0), LPARAM(0)) };
    }
}

pub(super) fn spawn(inner: Arc<Inner>, tx: Sender<BackendEvent>, wake: WakeFn) -> Result<()> {
    std::thread::Builder::new()
        .name("dockcraft-win32-events".into())
        .spawn(move || run(&inner, &tx, &wake))
        .map_err(BackendError::from)?;
    Ok(())
}

fn run(inner: &Inner, tx: &Sender<BackendEvent>, wake: &WakeFn) {
    let mut last: Option<DesktopSnapshot> = None;
    let mut last_screen: Option<ScreenInfo> = screen::screen_info().ok();
    let mut last_geometry: Option<PxRect> = None;
    let mut dirty = true; // instantané initial

    // SAFETY : tout est exécuté sur ce fil, qui possède sa file de messages et ses crochets.
    unsafe {
        let mut msg = MSG::default();
        // Force la création de la file de messages avant de publier l'identifiant du fil.
        let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
        HOOK_THREAD.store(GetCurrentThreadId(), Ordering::Relaxed);

        let ranges = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE),
            (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
            (EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        ];
        let hooks: Vec<HWINEVENTHOOK> = ranges
            .iter()
            .map(|&(lo, hi)| SetWinEventHook(lo, hi, Default::default(), Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS))
            .collect();
        if hooks.iter().any(|h| h.is_invalid()) {
            tracing::warn!("SetWinEventHook a échoué pour au moins un type d'événement");
        }
        SetTimer(None, 0, 1000, None);

        'outer: loop {
            if dirty {
                dirty = false;
                match inner.snapshot() {
                    Ok(snap) => {
                        ACTIVE.store(snap.active.map_or(0, |id| id.0 as usize), Ordering::Relaxed);
                        last_geometry = snap.active_geometry;
                        if last.as_ref() != Some(&snap) {
                            last = Some(snap.clone());
                            if tx.send(BackendEvent::Snapshot(snap)).is_err() {
                                break 'outer; // l'UI est fermée
                            }
                            wake();
                        }
                    }
                    Err(e) => tracing::warn!("instantané Windows impossible: {e}"),
                }
            }

            // Les rappels des crochets s'exécutent à l'intérieur de `GetMessageW` / `PeekMessageW`.
            if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                break;
            }
            match msg.message {
                WM_APP => {
                    // Rafale : on attend un instant puis on vide la file avant de relire quoi que ce soit.
                    std::thread::sleep(DEBOUNCE);
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {}
                    dirty = true;
                }
                WM_GEOM => {
                    // La fenêtre active bouge : on ne garde que la dernière position, sans relire les propriétés.
                    while PeekMessageW(&mut msg, None, WM_GEOM, WM_GEOM, PM_REMOVE).as_bool() {}
                    let active = ACTIVE.load(Ordering::Relaxed);
                    let now = (active != 0).then(|| visible_frame(hwnd(active as u64))).flatten();
                    if now != last_geometry {
                        last_geometry = now;
                        if tx.send(BackendEvent::ActiveGeometry(now)).is_err() {
                            break 'outer;
                        }
                        wake();
                    }
                }
                WM_TIMER => {
                    let now = screen::screen_info().ok();
                    if now != last_screen {
                        last_screen = now;
                        if tx.send(BackendEvent::ScreenChanged).is_err() {
                            break 'outer;
                        }
                        wake();
                    }
                }
                _ => {}
            }
        }

        for h in hooks.into_iter().filter(|h| !h.is_invalid()) {
            let _ = UnhookWinEvent(h);
        }
    }
    HOOK_THREAD.store(0, Ordering::Relaxed);
}
