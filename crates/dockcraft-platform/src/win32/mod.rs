//! Backend Windows 10/11 (Win32 via `windows-rs`) — **phase 3**.
//!
//! | Besoin du Dock                | Implémentation                                              | Fichier       |
//! |-------------------------------|-------------------------------------------------------------|---------------|
//! | Fenêtre « outil », au-dessus  | `WS_EX_TOOLWINDOW`, `HWND_TOPMOST`                           | `mod.rs`      |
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
pub mod console;
mod events;
mod frame_guard;
mod icons;
mod input;
pub mod launch;
pub mod pipe;
mod screen;
pub mod shell_icons;
mod shortcut;
mod toplevel;
pub mod trash;

pub use catalog::{APP_ID_SUFFIX, AppAction, AppEntry, WindowsCatalog};

use std::{
    ffi::c_void,
    mem::size_of,
    sync::{Arc, Mutex, MutexGuard, OnceLock, mpsc::Sender},
};

use dockcraft_core::{DockPosition, PxRect, WindowId};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute},
    System::Threading::GetCurrentProcessId,
    UI::WindowsAndMessaging::{
        FindWindowExW, GWL_EXSTYLE, GWL_STYLE, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, HWND_TOPMOST, IsIconic, IsWindow, IsWindowVisible, PostMessageW, SW_HIDE, SW_MINIMIZE,
        SW_RESTORE, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_CLOSE, WS_BORDER,
        WS_CAPTION, WS_DLGFRAME, WS_EX_APPWINDOW, WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME, WS_EX_NOACTIVATE, WS_EX_STATICEDGE, WS_EX_TOOLWINDOW, WS_EX_WINDOWEDGE, WS_MAXIMIZEBOX, WS_MINIMIZEBOX,
        WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
    },
};
use windows::core::PCWSTR;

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

/// Éléments de cadre retirés : plus de titre, bordure, bouton système, réduire/agrandir.
const FRAME_STYLES: u32 = WS_THICKFRAME.0 | WS_CAPTION.0 | WS_BORDER.0 | WS_DLGFRAME.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0;
/// Styles étendus retirés : `WS_EX_APPWINDOW` (winit le pose, et il l'emporte sur `TOOLWINDOW`) et tous les bords.
const EX_REMOVED: u32 = WS_EX_APPWINDOW.0 | WS_EX_WINDOWEDGE.0 | WS_EX_CLIENTEDGE.0 | WS_EX_DLGMODALFRAME.0 | WS_EX_STATICEDGE.0 | WS_EX_NOACTIVATE.0;
/// Absent d'Alt-Tab et de la barre des tâches. Le Dock reste activable (pas de `WS_EX_NOACTIVATE`) : un clic sur
/// lui retire le focus aux menus ouverts, qui se ferment alors (sinon un 2e clic les rouvrait).
const EX_ADDED: u32 = WS_EX_TOOLWINDOW.0;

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
    /// Fenêtre enregistrée comme AppBar et demande en attente.
    appbar: Mutex<appbar::State>,
    /// Zone cliquable courante (fenêtre, rectangles relatifs à la fenêtre).
    input: input::Shared,
    /// Dernière région appliquée par `SetWindowRgn` (évite de la réappliquer à l'identique).
    region: Mutex<Option<(u64, Option<Vec<PxRect>>)>>,
}

impl Inner {
    fn new(index: Arc<WindowsCatalog>) -> Self {
        Self { index, seen: Mutex::default(), appbar: Mutex::default(), input: Shared::default(), region: Mutex::default() }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(w) = self.appbar.get_mut().unwrap_or_else(|e| e.into_inner()).take_registered() {
            appbar::remove(hwnd(w));
        }
    }
}

/// Fenêtre de premier niveau **de ce processus** portant ce titre : un autre processus peut avoir le même.
fn find_own_window(title: &str) -> Option<HWND> {
    let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let mut after = None;
    loop {
        // SAFETY : `wide` est une chaîne UTF-16 terminée par un zéro, valide pendant l'appel.
        let h = unsafe { FindWindowExW(None, after, PCWSTR::null(), PCWSTR(wide.as_ptr())) }.ok()?;
        let mut pid = 0u32;
        // SAFETY : `pid` est valide pour l'écriture pendant l'appel.
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        // SAFETY : sans paramètre.
        if pid == unsafe { GetCurrentProcessId() } {
            return Some(h);
        }
        after = Some(h);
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
    fn any_pointer_button_down(&self) -> bool {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetAsyncKeyState(vkey: i32) -> i16;
        }
        const VK_LBUTTON: i32 = 0x01;
        const VK_RBUTTON: i32 = 0x02;
        const VK_MBUTTON: i32 = 0x04;
        unsafe { (GetAsyncKeyState(VK_LBUTTON) as u16 & 0x8000 != 0) || (GetAsyncKeyState(VK_RBUTTON) as u16 & 0x8000 != 0) || (GetAsyncKeyState(VK_MBUTTON) as u16 & 0x8000 != 0) }
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities { struts: true, input_region: true, window_list: true, minimize: true, positioning: true }
    }

    fn screen_info(&self) -> Result<ScreenInfo> {
        screen::screen_info()
    }

    /// Fenêtre « outil » (absente de la barre des tâches et d'Alt-Tab), toujours au-dessus.
    fn setup_dock_window(&self, window: NativeWindowId, _edge: DockPosition) -> Result<()> {
        if disabled("style") {
            return Ok(());
        }
        let h = hwnd(window);
        // SAFETY : `h` est la fenêtre du Dock, créée par winit dans ce processus.
        unsafe {
            let ex_old = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            // Diagnostic A/B : `DOCKCRAFT_WIN32_NOACTIVATE=1` rend le Dock non activable (ancien comportement).
            let no_activate = std::env::var_os("DOCKCRAFT_WIN32_NOACTIVATE").is_some_and(|v| v.to_str().is_some_and(|s| !s.is_empty() && s != "0"));
            let (added, removed) = if no_activate { (EX_ADDED | WS_EX_NOACTIVATE.0, EX_REMOVED & !WS_EX_NOACTIVATE.0) } else { (EX_ADDED, EX_REMOVED) };
            let ex_new = (ex_old & !removed) | added;

            // Le shell ne met à jour la barre des tâches / Alt-Tab qu'après un hide/show quand
            // `WS_EX_TOOLWINDOW` / `WS_EX_APPWINDOW` changent sur une fenêtre déjà visible.
            let hidden = IsWindowVisible(h).as_bool() && ex_new != ex_old;
            if hidden {
                let _ = ShowWindow(h, SW_HIDE);
            }

            // Lu après le hide : `WS_VISIBLE` ne doit pas être réécrit à la main.
            let style = GetWindowLongPtrW(h, GWL_STYLE) as u32;
            let style_new = (style & !FRAME_STYLES) | WS_POPUP.0;
            SetWindowLongPtrW(h, GWL_STYLE, style_new as isize);
            SetWindowLongPtrW(h, GWL_EXSTYLE, ex_new as isize);
            tracing::debug!("styles du Dock : avant {style:#x}/{ex_old:#x}, après {style_new:#x}/{ex_new:#x}");

            let dwm = |attribute: i32, value: u32| {
                // Windows 10 ignore les attributs qu'il ne connaît pas (coins, bordure) : l'échec est sans conséquence.
                let _ = DwmSetWindowAttribute(h, DWMWINDOWATTRIBUTE(attribute), &value as *const u32 as *const c_void, size_of::<u32>() as u32);
            };
            dwm(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND);
            dwm(DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE);
            dwm(DWMWA_NCRENDERING_POLICY, DWMNCRP_DISABLED);

            let pos = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            if hidden {
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            }
            frame_guard::install(h);
            pos?;
        }
        Ok(())
    }
    fn setup_popup_window(&self, window: NativeWindowId) -> Result<()> {
        let h = hwnd(window);
        // SAFETY : `h` est un viewport secondaire créé par egui dans ce processus.
        unsafe {
            let style = GetWindowLongPtrW(h, GWL_STYLE) as u32;
            let style_new = (style & !FRAME_STYLES) | WS_POPUP.0;
            SetWindowLongPtrW(h, GWL_STYLE, style_new as isize);

            let dwm = |attribute: i32, value: u32| {
                let _ = DwmSetWindowAttribute(h, DWMWINDOWATTRIBUTE(attribute), &value as *const u32 as *const c_void, size_of::<u32>() as u32);
            };
            dwm(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND);
            dwm(DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE);
            dwm(DWMWA_NCRENDERING_POLICY, DWMNCRP_DISABLED);

            let _ = SetWindowPos(h, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            frame_guard::install(h);
        }
        Ok(())
    }
    fn setup_popup_window_by_title(&self, title: &str) -> Result<bool> {
        let Some(h) = find_own_window(title) else { return Ok(false) };
        self.setup_popup_window(id_of(h))?;
        Ok(true)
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

    fn stacking_order(&self) -> Result<Vec<WindowId>> {
        Ok(self.inner.stacking_order())
    }

    fn restore_stacking(&self, order: &[WindowId]) -> Result<()> {
        toplevel::restore_stacking(order);
        Ok(())
    }

    /// `WM_CLOSE` seulement. Windows le refuse pour une fenêtre plus privilégiée (UIPI) : on rend l'erreur sans
    /// contourner cette protection.
    fn close_window(&self, id: WindowId) -> Result<()> {
        let h = self.live(id)?;
        // SAFETY : appel Win32 sans pointeur.
        unsafe { PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)) }.map_err(|e| BackendError::Protocol(format!("WM_CLOSE refusé (fenêtre élevée ?) : {e}")))
    }

    fn window_icon(&self, id: WindowId, min_size: u32) -> Result<Option<IconImage>> {
        Ok(icons::window_icon(hwnd(id.0), min_size))
    }

    fn window_thumbnail(&self, id: WindowId, max_w: u32, max_h: u32) -> Result<Option<IconImage>> {
        let h = HWND(id.0 as usize as *mut _);
        let Some((sw, sh)) = capturable_size(h) else { return Ok(None) };
        Ok(capture_bgra(h, sw, sh).map(|bgra| downscale_to_rgba(&bgra, (sw, sh), (max_w, max_h))))
    }
}

/// Taille de la fenêtre `h`, ou `None` si elle n'est pas capturable (invisible, réduite ou vide).
fn capturable_size(h: HWND) -> Option<(usize, usize)> {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic, IsWindowVisible};
    // SAFETY : `r` reste valide pendant `GetWindowRect`.
    unsafe {
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
            return None;
        }
        let mut r = RECT::default();
        if GetWindowRect(h, &mut r).is_err() {
            return None;
        }
        let sw = (r.right - r.left).max(0) as usize;
        let sh = (r.bottom - r.top).max(0) as usize;
        (sw != 0 && sh != 0).then_some((sw, sh))
    }
}

/// Copie le contenu de la fenêtre dans un tampon BGRA de haut en bas ; libère tous les objets GDI créés.
fn capture_bgra(h: HWND, sw: usize, sh: usize) -> Option<Vec<u8>> {
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, HDC, ReleaseDC, SelectObject,
    };
    #[link(name = "user32")]
    unsafe extern "system" {
        fn PrintWindow(hwnd: HWND, hdcblt: HDC, nflags: u32) -> i32;
    }
    // SAFETY : les objets GDI sont créés et libérés ici ; `bgra` a la taille que décrit `bmi`.
    unsafe {
        let hdc_screen = GetDC(None);
        let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
        if hdc_mem.is_invalid() {
            let _ = ReleaseDC(None, hdc_screen);
            return None;
        }
        let hbmp = CreateCompatibleBitmap(hdc_screen, sw as i32, sh as i32);
        let _ = ReleaseDC(None, hdc_screen);
        if hbmp.is_invalid() {
            let _ = DeleteDC(hdc_mem);
            return None;
        }

        let old = SelectObject(hdc_mem, hbmp.into());
        // PW_RENDERFULLCONTENT (2) permet de capturer les fenêtres DirectComposition / Chrome / Electron.
        let ok = PrintWindow(h, hdc_mem, 2) != 0 || PrintWindow(h, hdc_mem, 0) != 0;

        if !ok {
            SelectObject(hdc_mem, old);
            let _ = DeleteObject(hbmp.into());
            let _ = DeleteDC(hdc_mem);
            return None;
        }
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: sw as i32,
                biHeight: -(sh as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bgra = vec![0u8; sw * sh * 4];
        let lines = GetDIBits(hdc_mem, hbmp, 0, sh as u32, Some(bgra.as_mut_ptr() as *mut _), &mut bmi, DIB_RGB_COLORS);
        SelectObject(hdc_mem, old);
        let _ = DeleteObject(hbmp.into());
        let _ = DeleteDC(hdc_mem);
        (lines != 0).then_some(bgra)
    }
}

/// Réduit (au plus proche voisin, sans jamais agrandir) vers `max_w` × `max_h` et convertit en RGBA opaque.
fn downscale_to_rgba(bgra: &[u8], (sw, sh): (usize, usize), (max_w, max_h): (u32, u32)) -> IconImage {
    let scale = (max_w as f32 / sw as f32).min(max_h as f32 / sh as f32).min(1.0);
    let dw = ((sw as f32 * scale).round() as usize).max(1);
    let dh = ((sh as f32 * scale).round() as usize).max(1);
    let mut rgba = vec![0u8; dw * dh * 4];
    for y in 0..dh {
        let sy = (y * sh / dh).min(sh - 1);
        for x in 0..dw {
            let sx = (x * sw / dw).min(sw - 1);
            let si = (sy * sw + sx) * 4;
            let di = (y * dw + x) * 4;
            rgba[di] = bgra[si + 2];
            rgba[di + 1] = bgra[si + 1];
            rgba[di + 2] = bgra[si];
            rgba[di + 3] = 255;
        }
    }
    IconImage { width: dw as u32, height: dh as u32, rgba_premultiplied: rgba }
}

#[cfg(test)]
mod tests {
    use windows::{
        Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP},
        core::{HSTRING, w},
    };

    use super::*;

    #[test]
    fn finds_only_existing_windows_of_this_process() {
        let title = format!("dockcraft-test-{}", std::process::id());
        assert!(find_own_window(&title).is_none());
        // SAFETY : classe système « STATIC », chaînes valides pendant l'appel.
        let h = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), &HSTRING::from(&title), WS_POPUP, 0, 0, 1, 1, None, None, None, None) }.unwrap();
        assert_eq!(find_own_window(&title), Some(h));
        // SAFETY : fenêtre créée ci-dessus par ce thread.
        unsafe { DestroyWindow(h) }.unwrap();
    }
}
