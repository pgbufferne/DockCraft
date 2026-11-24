//! Backend Windows 10/11 — **phase 3** (stub structuré, non compilé sur Linux).
//!
//! Correspondance prévue avec Win32 (via `windows-rs`) :
//!
//! | Besoin du Dock                  | API                                                              |
//! |---------------------------------|------------------------------------------------------------------|
//! | Fenêtre « outil », au-dessus    | `WS_EX_TOOLWINDOW \| WS_EX_TOPMOST \| WS_EX_NOACTIVATE`, `SetWindowPos(HWND_TOPMOST)` |
//! | Réserver l'espace (≈ struts)    | AppBar : `SHAppBarMessage(ABM_NEW / ABM_QUERYPOS / ABM_SETPOS)`   |
//! | Zone cliquable                  | `SetWindowRgn` ou `WS_EX_LAYERED` + `WS_EX_TRANSPARENT` par zone |
//! | Liste des fenêtres              | `EnumWindows` + filtre (`IsWindowVisible`, `GetWindowLongPtr`, `DWMWA_CLOAKED`) |
//! | Suivi des changements           | `SetWinEventHook(EVENT_OBJECT_CREATE/DESTROY/NAMECHANGE, EVENT_SYSTEM_FOREGROUND)` |
//! | Activer / minimiser / fermer    | `SetForegroundWindow` (+ `ShowWindow(SW_RESTORE)`) / `ShowWindow(SW_MINIMIZE)` / `PostMessageW(WM_CLOSE)` |
//! | Icône                           | `WM_GETICON` / `GetClassLongPtr(GCLP_HICON)` → `GetDIBits`        |
//! | Fichiers `.desktop`             | remplacés par les raccourcis du menu Démarrer (`.lnk`) et les AUMID |

use std::sync::mpsc::Sender;

use dockcraft_core::{DockPosition, PxRect, WindowId};

use crate::backend::*;

pub struct WindowsBackend;

fn unsupported<T>(feature: &'static str) -> Result<T> {
    Err(BackendError::Unsupported { backend: "windows", feature })
}

impl WindowsBackend {
    pub fn new() -> Result<Self> {
        Ok(Self)
    }
}

impl DesktopBackend for WindowsBackend {
    fn name(&self) -> &'static str {
        "windows"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities { struts: false, input_region: false, window_list: false, minimize: false }
    }
    fn screen_info(&self) -> Result<ScreenInfo> {
        unsupported("EnumDisplayMonitors")
    }
    fn setup_dock_window(&self, _: NativeWindowId, _: DockPosition) -> Result<()> {
        unsupported("styles étendus + topmost")
    }
    fn window_geometry(&self, _: NativeWindowId) -> Result<PxRect> {
        unsupported("GetWindowRect")
    }
    fn place_window(&self, _: NativeWindowId, _: PxRect) -> Result<()> {
        unsupported("SetWindowPos")
    }
    fn reserve_space(&self, _: NativeWindowId, _: Option<StrutReservation>) -> Result<()> {
        unsupported("SHAppBarMessage")
    }
    fn set_input_region(&self, _: NativeWindowId, _: Option<&[PxRect]>) -> Result<()> {
        unsupported("SetWindowRgn")
    }
    fn snapshot(&self) -> Result<DesktopSnapshot> {
        unsupported("EnumWindows")
    }
    fn start_event_stream(&self, _: Sender<BackendEvent>, _: WakeFn) -> Result<()> {
        unsupported("SetWinEventHook")
    }
    fn activate_window(&self, _: WindowId) -> Result<()> {
        unsupported("SetForegroundWindow")
    }
    fn minimize_window(&self, _: WindowId) -> Result<()> {
        unsupported("ShowWindow(SW_MINIMIZE)")
    }
    fn close_window(&self, _: WindowId) -> Result<()> {
        unsupported("PostMessage(WM_CLOSE)")
    }
    fn window_icon(&self, _: WindowId, _: u32) -> Result<Option<IconImage>> {
        Ok(None)
    }
}
