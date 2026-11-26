//! Backend Windows 10/11 (Win32 via `windows-rs`) — **phase 3**.
//!
//! | Besoin du Dock                | Implémentation                                              | Fichier       |
//! |-------------------------------|-------------------------------------------------------------|---------------|
//! | Fenêtre « outil », au-dessus  | `WS_EX_TOOLWINDOW \| WS_EX_NOACTIVATE`, `HWND_TOPMOST`       | `mod.rs`      |
//! | Réserver l'espace (≈ struts)  | AppBar : `SHAppBarMessage(ABM_NEW / QUERYPOS / SETPOS)`      | `appbar.rs`   |
//! | Zone cliquable                | passage « transparent aux clics » selon la position du curseur | `input.rs`  |
//! | Liste des fenêtres            | `EnumWindows` + filtre type Alt-Tab (visible, non « cloaked »…) | `toplevel.rs` |
//! | Suivi des changements         | `SetWinEventHook` dans un thread à boucle de messages        | `events.rs`   |
//! | Moniteurs                     | `EnumDisplayMonitors` (pixels physiques)                     | `screen.rs`   |
//! | Icône d'une fenêtre           | `WM_GETICON` / `GCLP_HICON` → `GetDIBits`                    | `icons.rs`    |
//! | Activer / minimiser / fermer  | `SetForegroundWindow` (+ `SW_RESTORE`) / `SW_MINIMIZE` / `WM_CLOSE` | `mod.rs` |
//! | IPC de la CLI                 | named pipe                                                   | `pipe.rs`     |
//! | Applications installées       | raccourcis `.lnk` du menu Démarrer (COM `IShellLinkW`)       | `catalog.rs`, `shortcut.rs` |
//! | Lancer une application        | `ShellExecuteExW`                                            | `launch.rs`   |
//! | Icônes d'applications          | `SHDefExtractIconW` (alias `icons` côté UI)                  | `shell_icons.rs` |
//!
//! Coordonnées : **pixels physiques**, comme sous X11 (winit rend le processus « per-monitor DPI aware »).
//!
//! Ce module est le seul de la crate à autoriser `unsafe` (la crate est en `deny`).
#![allow(unsafe_code)]

mod appbar;
mod catalog;
mod events;
mod icons;
mod input;
pub mod launch;
pub mod pipe;
mod screen;
pub mod shell_icons;
mod shortcut;
mod toplevel;

pub use catalog::{APP_ID_SUFFIX, AppAction, AppEntry, WindowsCatalog};

use std::{
    ffi::c_void,
    mem::size_of,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock,
        atomic::AtomicBool,
        mpsc::Sender,
    },
};

use dockcraft_core::{DockPosition, PxRect, WindowId};
use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute},
    UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GWL_STYLE, GetWindowLongPtrW, GetWindowRect, HWND_TOPMOST, IsIconic, IsWindow, PostMessageW, SW_MINIMIZE, SW_RESTORE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_CLOSE, WS_BORDER, WS_CAPTION, WS_DLGFRAME, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
    },
};
use windows::Win32::Foundation::{LPARAM, WPARAM};

use input::Shared;

use crate::backend::*;

impl From<windows::core::Error> for BackendError {
    fn from(e: windows::core::Error) -> Self {
        BackendError::Protocol(e.to_string())
    }
}

const DWMWA_NCRENDERING_POLICY: i32 = 2;
const DWMWA_WINDOW_CORNER_PREFERENCE: i32 = 33;
const DWMWA_BORDER_COLOR: i32 = 34;
const DWMNCRP_DISABLED: u32 = 1;
const DWMWCP_DONOTROUND: u32 = 1;
const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;

/// Diagnostic : `DOCKCRAFT_WIN32_DISABLE=style,passthrough,appbar` désactive ces parties du backend
/// (styles de fenêtre / transparence aux clics / réservation d'espace) pour isoler un problème d'affichage.
pub(super) fn disabled(feature: &str) -> bool {
    static LIST: OnceLock<Vec<String>> = OnceLock::new();
    let list = LIST.get_or_init(|| {
        let v: Vec<String> = std::env::var("DOCKCRAFT_WIN32_DISABLE").unwrap_or_default().split(',').map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect();
        if !v.is_empty() {
            tracing::warn!("parties du backend Windows désactivées : {v:?}");
        }
        v
    });
    list.iter().any(|f| f == feature)
}

/// Verrou tolérant à l'empoisonnement : un thread paniqué ne doit pas figer le Dock.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn hwnd(id: u64) -> HWND {
    HWND(id as usize as *mut c_void)
}

fn id_of(h: HWND) -> u64 {
    h.0 as usize as u64
}

fn px(r: RECT) -> PxRect {
    PxRect::new(r.left, r.top, (r.right - r.left).max(0) as u32, (r.bottom - r.top).max(0) as u32)
}

/// État partagé entre l'UI, le thread d'événements et le thread de zone cliquable.
pub(crate) struct Inner {
    /// Catalogue d'applications : rattache chaque fenêtre à son raccourci.
    index: Arc<WindowsCatalog>,
    /// Identifiants de fenêtres dans l'ordre où elles ont été vues (ordre d'affichage stable :
    /// `EnumWindows` suit l'ordre Z, qui change à chaque changement de focus).
    seen: Mutex<Vec<u64>>,
    /// Fenêtre enregistrée comme AppBar, le cas échéant.
    appbar: Mutex<Option<u64>>,
    /// Zone cliquable courante (fenêtre, rectangles relatifs à la fenêtre).
    input: input::Shared,
    input_thread_started: AtomicBool,
}

impl Inner {
    fn new(index: Arc<WindowsCatalog>) -> Self {
        Self { index, seen: Mutex::default(), appbar: Mutex::default(), input: Shared::default(), input_thread_started: AtomicBool::new(false) }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(w) = lock(&self.appbar).take() {
            appbar::remove(hwnd(w));
        }
    }
}

pub struct WindowsBackend {
    inner: Arc<Inner>,
}

impl WindowsBackend {
    pub fn new(index: Arc<WindowsCatalog>) -> Result<Self> {
        Ok(Self { inner: Arc::new(Inner::new(index)) })
    }

    fn live(&self, id: WindowId) -> Result<HWND> {
        let h = hwnd(id.0);
        // SAFETY : `IsWindow` accepte n'importe quelle valeur de HWND.
        if unsafe { IsWindow(Some(h)) }.as_bool() { Ok(h) } else { Err(BackendError::NoSuchWindow(id.0)) }
    }
}

impl DesktopBackend for WindowsBackend {
    fn name(&self) -> &'static str {
        "windows"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities { struts: true, input_region: true, window_list: true, minimize: true }
    }

    fn screen_info(&self) -> Result<ScreenInfo> {
        screen::screen_info()
    }

    /// Fenêtre « outil » (absente de la barre des tâches et d'Alt-Tab), qui ne vole pas le focus,
    /// toujours au-dessus.
    fn setup_dock_window(&self, window: NativeWindowId, _edge: DockPosition) -> Result<()> {
        if disabled("style") {
            return Ok(());
        }
        let h = hwnd(window);
        // SAFETY : `h` est la fenêtre du Dock, créée par winit dans ce processus.
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            SetWindowLongPtrW(h, GWL_EXSTYLE, ex | (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) as isize);

            // Plus aucun élément de cadre : winit laisse `WS_THICKFRAME` aux fenêtres redimensionnables, et
            // Windows 11 y dessine alors une bordure grise fine, des coins arrondis et une ombre.
            let frame = WS_THICKFRAME.0 | WS_CAPTION.0 | WS_BORDER.0 | WS_DLGFRAME.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0;
            let style = GetWindowLongPtrW(h, GWL_STYLE);
            SetWindowLongPtrW(h, GWL_STYLE, style & !(frame as isize));
            let dwm = |attribute: i32, value: u32| {
                // Windows 10 ignore les attributs qu'il ne connaît pas (coins, bordure) : l'échec est sans conséquence.
                let _ = DwmSetWindowAttribute(h, DWMWINDOWATTRIBUTE(attribute), &value as *const u32 as *const c_void, size_of::<u32>() as u32);
            };
            dwm(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND);
            dwm(DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE);
            dwm(DWMWA_NCRENDERING_POLICY, DWMNCRP_DISABLED);

            SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED)?;
        }
        Ok(())
    }

    fn window_geometry(&self, window: NativeWindowId) -> Result<PxRect> {
        let mut r = RECT::default();
        // SAFETY : `r` est valide pour l'écriture pendant l'appel.
        unsafe { GetWindowRect(hwnd(window), &mut r)? };
        Ok(px(r))
    }

    fn place_window(&self, window: NativeWindowId, rect: PxRect) -> Result<()> {
        // SAFETY : appel Win32 sans pointeur.
        unsafe { SetWindowPos(hwnd(window), None, rect.x, rect.y, rect.w as i32, rect.h as i32, SWP_NOZORDER | SWP_NOACTIVATE)? };
        Ok(())
    }

    fn reserve_space(&self, window: NativeWindowId, strut: Option<StrutReservation>) -> Result<()> {
        self.inner.reserve_space(window, strut)
    }

    fn set_input_region(&self, window: NativeWindowId, region: Option<&[PxRect]>) -> Result<()> {
        self.inner.set_input_region(window, region)
    }

    fn snapshot(&self) -> Result<DesktopSnapshot> {
        self.inner.snapshot()
    }

    fn start_event_stream(&self, tx: Sender<BackendEvent>, wake: WakeFn) -> Result<()> {
        events::spawn(Arc::clone(&self.inner), tx, wake)
    }

    /// Désiconifie si besoin, puis passe la fenêtre au premier plan.
    fn activate_window(&self, id: WindowId) -> Result<()> {
        let h = self.live(id)?;
        // SAFETY : appels Win32 sans pointeur sur une fenêtre existante.
        unsafe {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            // Peut être refusé par Windows (verrou de premier plan) : la fenêtre clignote alors dans la barre.
            if !SetForegroundWindow(h).as_bool() {
                tracing::debug!("SetForegroundWindow refusé pour {:#x}", id.0);
            }
        }
        Ok(())
    }

    fn minimize_window(&self, id: WindowId) -> Result<()> {
        let h = self.live(id)?;
        // SAFETY : appel Win32 sans pointeur.
        let _ = unsafe { ShowWindow(h, SW_MINIMIZE) };
        Ok(())
    }

    /// `WM_CLOSE` : fermeture « polie », l'application peut demander confirmation.
    fn close_window(&self, id: WindowId) -> Result<()> {
        let h = self.live(id)?;
        // SAFETY : appel Win32 sans pointeur.
        unsafe { PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0))? };
        Ok(())
    }

    fn window_icon(&self, id: WindowId, min_size: u32) -> Result<Option<IconImage>> {
        Ok(icons::window_icon(hwnd(id.0), min_size))
    }
}
