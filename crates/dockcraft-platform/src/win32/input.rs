//! Zone cliquable. Windows n'a pas de « région d'entrée » séparée de la forme visible :
//! `SetWindowRgn` rognerait aussi le dessin (étiquettes, rebonds), or la fenêtre du Dock est plus
//! grande que sa partie cliquable.
//!
//! On rend donc la fenêtre « transparente aux clics » (`WS_EX_LAYERED | WS_EX_TRANSPARENT`, comme le
//! fait winit pour `set_cursor_hittest(false)`) tant que le curseur est hors de la zone, et on la
//! rétablit dès qu'il y entre. Un petit thread interroge la position du curseur (~60 Hz) : une fenêtre
//! transparente aux clics ne reçoit plus aucun événement souris, il ne peut donc pas s'agir d'un rappel.

use std::{
    sync::{Arc, Mutex, atomic::Ordering},
    thread,
    time::Duration,
};

use dockcraft_core::PxRect;
use windows::Win32::{
    Foundation::{COLORREF, POINT, RECT},
    UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetCursorPos, GetWindowLongPtrW, GetWindowRect, IsWindow, LWA_ALPHA, SetLayeredWindowAttributes, SetWindowLongPtrW, WS_EX_LAYERED, WS_EX_TRANSPARENT,
    },
};

use super::{Inner, hwnd, lock};
use crate::backend::Result;

/// (fenêtre, rectangles cliquables relatifs à la fenêtre, en pixels).
pub(super) type Shared = Arc<Mutex<Option<(u64, Vec<PxRect>)>>>;

const POLL: Duration = Duration::from_millis(16);

fn set_passthrough(window: u64, on: bool) {
    let h = hwnd(window);
    // SAFETY : fenêtre du Dock, créée dans ce processus.
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        if on {
            if ex & (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) != WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0 {
                SetWindowLongPtrW(h, GWL_EXSTYLE, (ex | WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) as isize);
                // Une fenêtre « layered » n'est affichée qu'après avoir reçu ses attributs.
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
            }
        } else if ex & WS_EX_TRANSPARENT.0 != 0 {
            // WS_EX_LAYERED reste : le retirer ferait clignoter la fenêtre.
            SetWindowLongPtrW(h, GWL_EXSTYLE, (ex & !WS_EX_TRANSPARENT.0) as isize);
        }
    }
}

fn cursor_in_region(window: u64, rects: &[PxRect]) -> bool {
    let mut win = RECT::default();
    let mut p = POINT::default();
    // SAFETY : `win` et `p` sont valides pour l'écriture.
    unsafe {
        if GetWindowRect(hwnd(window), &mut win).is_err() || GetCursorPos(&mut p).is_err() {
            return true; // dans le doute, la fenêtre reste interactive
        }
    }
    let (x, y) = (p.x - win.left, p.y - win.top);
    rects.iter().any(|r| r.contains(x, y))
}

fn run(shared: Shared) {
    let mut passthrough = false;
    let mut window = 0u64;
    loop {
        thread::sleep(POLL);
        if Arc::strong_count(&shared) == 1 {
            return; // le backend a disparu
        }
        let state = lock(&shared).clone();
        let want = match &state {
            Some((w, rects)) => {
                window = *w;
                // SAFETY : `IsWindow` accepte n'importe quelle valeur.
                if !unsafe { IsWindow(Some(hwnd(window))) }.as_bool() {
                    return;
                }
                !cursor_in_region(window, rects)
            }
            None => false,
        };
        if want != passthrough && window != 0 {
            set_passthrough(window, want);
            passthrough = want;
        }
    }
}

impl Inner {
    /// `Some` : seuls ces rectangles (relatifs à la fenêtre) reçoivent les clics ; `None` : toute la fenêtre.
    pub(super) fn set_input_region(&self, window: u64, region: Option<&[PxRect]>) -> Result<()> {
        *lock(&self.input) = region.map(|r| (window, r.to_vec()));
        if region.is_none() {
            set_passthrough(window, false);
        }
        if !self.input_thread_started.swap(true, Ordering::AcqRel) {
            let shared = Arc::clone(&self.input);
            thread::Builder::new().name("dockcraft-win32-input".into()).spawn(move || run(shared))?;
        }
        Ok(())
    }
}
