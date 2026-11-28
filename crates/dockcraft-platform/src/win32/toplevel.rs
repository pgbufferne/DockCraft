//! Fenêtres de premier niveau : `EnumWindows` + filtre « façon Alt-Tab ».

use std::{ffi::c_void, mem::size_of, path::Path, sync::OnceLock};

use dockcraft_core::{WindowId, WindowInfo};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, RECT},
        Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
        System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
        UI::WindowsAndMessaging::{
            EnumWindows, GA_ROOTOWNER, GW_OWNER, GWL_EXSTYLE, GetAncestor, GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
            GetClassNameW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
        },
    },
    core::{BOOL, PWSTR},
};

use super::{Inner, WindowsCatalog, hwnd, id_of, lock, px};
use dockcraft_core::PxRect;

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

/// Position absolue et taille de la fenêtre **telle qu'elle apparaît** (sans l'ombre invisible que
/// `GetWindowRect` inclut sous Windows 10/11) ; `None` si elle est minimisée.
pub(super) fn visible_frame(h: HWND) -> Option<PxRect> {
    let mut r = RECT::default();
    // SAFETY : `r` est valide pour l'écriture, de la taille annoncée.
    unsafe {
        if IsIconic(h).as_bool() {
            return None;
        }
        if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut RECT as *mut c_void, size_of::<RECT>() as u32).is_err() {
            GetWindowRect(h, &mut r).ok()?;
        }
    }
    Some(px(r))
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

/// Nom de classe de la fenêtre (`CabinetWClass` pour une fenêtre de l'Explorateur de fichiers).
fn window_class(h: HWND) -> String {
    let mut buf = [0u16; 256];
    // SAFETY : le tampon est valide pour l'écriture.
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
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

/// Chemin de notre propre exécutable : toute fenêtre d'un processus `dockcraft` (même autre que le nôtre,
/// ex. un panneau de menu lancé à part) est exclue du Dock.
fn own_exe() -> Option<&'static str> {
    static EXE: OnceLock<Option<String>> = OnceLock::new();
    EXE.get_or_init(|| std::env::current_exe().ok().map(|p| p.to_string_lossy().into_owned())).as_deref()
}

/// `None` pour les fenêtres qui n'ont pas leur place dans un Dock : invisibles, « cloaked » (autre
/// bureau virtuel, application UWP suspendue), fenêtres outil, fenêtres possédées, sans titre,
/// ou appartenant à DockCraft lui-même.
fn read_window(h: HWND, catalog: &WindowsCatalog) -> Option<WindowInfo> {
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
        // Application : par le chemin de l'exécutable (cible d'un raccourci du menu Démarrer). La « classe »
        // (nom de l'exécutable sans extension, ex. `firefox`) regroupe les fenêtres des programmes inconnus.
        let exe = process_exe(pid);
        if exe.as_deref().zip(own_exe()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b)) {
            return None;
        }
        // Les fenêtres de dossiers appartiennent à `explorer.exe` (un hôte) : on les reconnaît à leur classe.
        let entry = if window_class(h) == "CabinetWClass" { catalog.file_explorer() } else { exe.as_deref().and_then(|p| catalog.resolve_exe(Path::new(p))) };
        let app_id = entry.map(|e| e.id.clone());
        let wm_class = exe.as_deref().and_then(|p| Path::new(p).file_stem().map(|s| s.to_string_lossy().into_owned()));
        Some(WindowInfo {
            id: WindowId(id_of(h)),
            title,
            wm_class,
            app_id,
            pid: (pid != 0).then_some(pid),
            minimized: IsIconic(h).as_bool(),
            ..Default::default()
        })
    }
}

impl Inner {
    pub(super) fn snapshot(&self) -> Result<DesktopSnapshot> {
        let mut windows: Vec<WindowInfo> = top_level_windows().into_iter().filter_map(|h| read_window(h, &self.index)).collect();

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
        let active_geometry = active.and_then(|id| windows.iter().find(|w| w.id == id)).and_then(|w| visible_frame(hwnd(w.id.0)));
        Ok(DesktopSnapshot { windows, active, active_geometry })
    }
}
