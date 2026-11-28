//! Moniteurs : `EnumDisplayMonitors` + `GetMonitorInfoW`, en pixels physiques.

use std::mem::size_of;

use windows::{
    Win32::{
        Foundation::{LPARAM, RECT},
        Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MONITORINFOEXW, MonitorFromWindow},
    },
    core::BOOL,
};

use super::px;
use crate::backend::{BackendError, MonitorInfo, Result, ScreenInfo};

const MONITORINFOF_PRIMARY: u32 = 1;

unsafe extern "system" fn collect(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    // SAFETY : `data` est le `&mut Vec<MonitorInfo>` passé par `screen_info`, vivant pendant l'énumération.
    let out = unsafe { &mut *(data.0 as *mut Vec<MonitorInfo>) };
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY : `MONITORINFOEXW` commence par un `MONITORINFO` (cbSize indique la variante étendue).
    if unsafe { GetMonitorInfoW(monitor, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO) }.as_bool() {
        let len = mi.szDevice.iter().position(|c| *c == 0).unwrap_or(mi.szDevice.len());
        out.push(MonitorInfo {
            name: String::from_utf16_lossy(&mi.szDevice[..len]),
            rect: px(mi.monitorInfo.rcMonitor),
            primary: mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        });
    }
    BOOL(1)
}

/// `size` = (plus grand bord droit, plus grand bord bas) des moniteurs : même convention que le
/// backend Wayland. `appbar.rs` s'en sert pour retrouver l'épaisseur depuis un `StrutReservation`.
pub(super) fn screen_info() -> Result<ScreenInfo> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    // SAFETY : le pointeur vers `monitors` reste valide pendant l'appel, qui est synchrone.
    let ok = unsafe { EnumDisplayMonitors(None, None, Some(collect), LPARAM(&mut monitors as *mut Vec<MonitorInfo> as isize)) };
    if !ok.as_bool() || monitors.is_empty() {
        return Err(BackendError::Protocol("aucun moniteur énuméré par Windows".into()));
    }
    if !monitors.iter().any(|m| m.primary) {
        monitors[0].primary = true;
    }
    let size = monitors.iter().fold((0, 0), |(w, h), m| (w.max(m.rect.right().max(0) as u32), h.max(m.rect.bottom().max(0) as u32)));
    Ok(ScreenInfo { size, monitors })
}

/// Zone de travail (moniteur moins barre des tâches et AppBars) du moniteur qui porte la fenêtre.
pub(super) fn work_rect_of(hwnd: windows::Win32::Foundation::HWND) -> Option<RECT> {
    // SAFETY : appels Win32 sur des valeurs ; `mi` est valide pour l'écriture.
    unsafe {
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(mon, &mut mi).as_bool().then_some(mi.rcWork)
    }
}

/// Rectangle du moniteur qui porte (ou est le plus proche de) la fenêtre.
pub(super) fn monitor_rect_of(hwnd: windows::Win32::Foundation::HWND) -> Option<RECT> {
    // SAFETY : appels Win32 sur des valeurs ; `mi` est valide pour l'écriture.
    unsafe {
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(mon, &mut mi).as_bool().then_some(mi.rcMonitor)
    }
}
