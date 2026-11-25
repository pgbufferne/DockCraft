//! Fenêtres de premier niveau : `EnumWindows` + filtre « façon Alt-Tab ».

use std::{ffi::c_void, mem::size_of, path::Path};

use dockcraft_core::{WindowId, WindowInfo};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM},
        Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
        System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
        UI::WindowsAndMessaging::{
            EnumWindows, GA_ROOTOWNER, GW_OWNER, GWL_EXSTYLE, GetAncestor, GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW,
            GetWindowThreadProcessId, IsIconic, IsWindowVisible, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
        },
    },
    core::{BOOL, PWSTR},
};

use super::{Inner, id_of, lock};
use crate::backend::{DesktopSnapshot, Result};

unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
    // SAFETY : `data` est le `&mut Vec<HWND>` passé par `top_level_windows`.
    unsafe { &mut *(data.0 as *mut Vec<HWND>) }.push(hwnd);
    BOOL(1)
}

fn top_level_windows() -> Vec<HWND> {
    let mut all: Vec<HWND> = Vec::new();
    // SAFETY : le pointeur vers `all` reste valide pendant l'appel, qui est synchrone.
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&mut all as *mut Vec<HWND> as isize)) };
    all
}

fn is_cloaked(h: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY : `cloaked` est un `u32` valide, de la taille annoncée.
    let r = unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut c_void, size_of::<u32>() as u32) };
    r.is_ok() && cloaked != 0
}

fn title(h: HWND) -> String {
    // SAFETY : le tampon a la taille annoncée (+1 pour le NUL).
    unsafe {
        let len = GetWindowTextLengthW(h);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(h, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

/// Chemin complet de l'exécutable d'un processus.
fn process_exe(pid: u32) -> Option<String> {
    // SAFETY : le tampon et `len` sont valides ; le handle est fermé avant de sortir.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// `None` pour les fenêtres qui n'ont pas leur place dans un Dock : invisibles, « cloaked » (autre
/// bureau virtuel, application UWP suspendue), fenêtres outil, fenêtres possédées, sans titre,
/// ou appartenant à DockCraft lui-même.
fn read_window(h: HWND) -> Option<WindowInfo> {
    // SAFETY : appels Win32 sur des valeurs ; `pid` est valide pour l'écriture.
    unsafe {
        if !IsWindowVisible(h).as_bool() || is_cloaked(h) {
            return None;
        }
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        let app_window = ex & WS_EX_APPWINDOW.0 != 0;
        if ex & WS_EX_TOOLWINDOW.0 != 0 && !app_window {
            return None;
        }
        let owned = GetWindow(h, GW_OWNER).map(|o| !o.0.is_null()).unwrap_or(false);
        if owned && !app_window {
            return None;
        }
        let title = title(h);
        if title.is_empty() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == std::process::id() {
            return None;
        }
        // La « classe » sert au regroupement tant qu'aucun catalogue d'applications Windows n'existe :
        // nom du fichier exécutable sans extension (ex. `firefox`).
        let wm_class = process_exe(pid).and_then(|p| Path::new(&p).file_stem().map(|s| s.to_string_lossy().into_owned()));
        Some(WindowInfo {
            id: WindowId(id_of(h)),
            title,
            wm_class,
            pid: (pid != 0).then_some(pid),
            minimized: IsIconic(h).as_bool(),
            ..Default::default()
        })
    }
}

impl Inner {
    pub(super) fn snapshot(&self) -> Result<DesktopSnapshot> {
        let mut windows: Vec<WindowInfo> = top_level_windows().into_iter().filter_map(read_window).collect();

        // Ordre stable : première apparition (et non ordre Z).
        {
            let mut seen = lock(&self.seen);
            seen.retain(|id| windows.iter().any(|w| w.id.0 == *id));
            for w in &windows {
                if !seen.contains(&w.id.0) {
                    seen.push(w.id.0);
                }
            }
            windows.sort_by_key(|w| seen.iter().position(|s| *s == w.id.0));
        }

        // La fenêtre au premier plan peut être une fenêtre possédée (boîte de dialogue) : on remonte au propriétaire.
        // SAFETY : appels Win32 sans pointeur de sortie.
        let (fg, root) = unsafe {
            let fg = GetForegroundWindow();
            (fg, GetAncestor(fg, GA_ROOTOWNER))
        };
        let active = [id_of(fg), id_of(root)].into_iter().find(|id| windows.iter().any(|w| w.id.0 == *id)).map(WindowId);
        Ok(DesktopSnapshot { windows, active })
    }
}
