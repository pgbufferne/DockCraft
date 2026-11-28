//! Zone cliquable. Windows n'a pas de « région d'entrée » séparée de la forme visible. Deux modes,
//! choisis par `DOCKCRAFT_WIN32_PASSTHROUGH` :
//!
//! * `layered` (défaut) : `WS_EX_LAYERED | WS_EX_TRANSPARENT` (comme `set_cursor_hittest(false)` de winit) tant que
//!   le curseur est hors de la zone ; un thread lit la position du curseur (~60 Hz), car une fenêtre
//!   transparente aux clics ne reçoit plus aucun événement souris. Ne rogne rien (ni bords du dock, ni
//!   étiquettes), mais dépend de la façon dont wgpu compose la fenêtre ;
//! * `region` : `SetWindowRgn`. Robuste avec tout moteur de rendu, mais rogne aussi le dessin hors de la
//!   zone : bords du dock coupés pendant les animations de taille, étiquettes des icônes coupées ;
//! * `off` : toute la fenêtre reste cliquable.

use std::{
    sync::{Arc, Mutex, OnceLock, atomic::Ordering},
    thread,
    time::Duration,
};

use dockcraft_core::PxRect;
use windows::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::{CombineRgn, CreateRectRgn, DeleteObject, HGDIOBJ, RGN_OR, SetWindowRgn},
    UI::WindowsAndMessaging::{GWL_EXSTYLE, GetCursorPos, GetWindowLongPtrW, GetWindowRect, IsWindow, SetWindowLongPtrW, WS_EX_LAYERED, WS_EX_TRANSPARENT},
};

use super::{Inner, hwnd, lock};
use crate::backend::Result;

/// (fenêtre, rectangles cliquables relatifs à la fenêtre, en pixels).
pub(super) type Shared = Arc<Mutex<Option<(u64, Vec<PxRect>)>>>;

const POLL: Duration = Duration::from_millis(16);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Region,
    Layered,
    Off,
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let m = match std::env::var("DOCKCRAFT_WIN32_PASSTHROUGH").unwrap_or_default().trim().to_lowercase().as_str() {
            "region" => Mode::Region,
            "off" => Mode::Off,
            _ => Mode::Layered,
        };
        tracing::info!("zone cliquable (Windows) : {m:?}");
        m
    })
}

/// `SetWindowRgn` : seule l'union des rectangles (relatifs à la fenêtre) existe pour le système ; `None` rend la fenêtre entière.
fn set_region(window: u64, rects: Option<&[PxRect]>) -> bool {
    let h = hwnd(window);
    // SAFETY : les régions créées ici sont soit données au système (qui les possède alors), soit supprimées.
    unsafe {
        let rgn = rects.map(|rects| {
            let mut acc = CreateRectRgn(0, 0, 0, 0);
            for r in rects.iter().filter(|r| r.w > 0 && r.h > 0) {
                let one = CreateRectRgn(r.x, r.y, r.right(), r.bottom());
                CombineRgn(Some(acc), Some(acc), Some(one), RGN_OR);
                let _ = DeleteObject(HGDIOBJ(one.0));
            }
            acc
        });
        // `None` = `SetWindowRgn(hwnd, None, true)` : la fenêtre entière redevient cliquable.
        let ok = SetWindowRgn(h, rgn, true) != 0;
        if !ok {
            if let Some(r) = rgn {
                let _ = DeleteObject(HGDIOBJ(r.0));
            }
            tracing::debug!("SetWindowRgn refusé");
        }
        ok
    }
}

fn set_passthrough(window: u64, on: bool) {
    let h = hwnd(window);
    // SAFETY : fenêtre du Dock, créée dans ce processus.
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        let layered_transparent = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
        if on && ex & layered_transparent != layered_transparent {
            SetWindowLongPtrW(h, GWL_EXSTYLE, (ex | layered_transparent) as isize);
        } else if !on && ex & WS_EX_TRANSPARENT.0 != 0 {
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
        if super::disabled("passthrough") {
            return Ok(());
        }
        match mode() {
            Mode::Off => {}
            Mode::Region => {
                tracing::debug!("zone cliquable (SetWindowRgn) : fenêtre {window:#x}, rectangles {region:?}");
                let next = (window, region.map(<[PxRect]>::to_vec));
                let mut last = lock(&self.region);
                if last.as_ref() != Some(&next) && set_region(window, region) {
                    *last = Some(next);
                }
            }
            Mode::Layered => {
                *lock(&self.input) = region.map(|r| (window, r.to_vec()));
                if region.is_none() {
                    set_passthrough(window, false);
                }
                if !self.input_thread_started.swap(true, Ordering::AcqRel) {
                    let shared = Arc::clone(&self.input);
                    thread::Builder::new().name("dockcraft-win32-input".into()).spawn(move || run(shared))?;
                }
            }
        }
        Ok(())
    }
}
