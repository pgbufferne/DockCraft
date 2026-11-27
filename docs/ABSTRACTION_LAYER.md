# DockCraft — Platform Abstraction Layer Reference

This document describes the **complete public API** of `dockcraft-platform` that UI code (`dockcraft-ui`) must use.  
**Rule:** UI code must **never** import `x11::`, `win32::`, `wayland::`, or call platform syscalls directly. All interaction goes through the traits and types re-exported from `dockcraft_platform`.

---

## 1. Core Traits (The Contract)

### `DesktopBackend` — Window Manager Integration

Implemented by `X11Backend`, `WaylandBackend`, `WindowsBackend`.  
Created once at startup via `dockcraft_platform::create_backend(index)`.

```rust
pub trait DesktopBackend: Send + Sync + 'static {
    /// Starts the background thread that pushes `BackendEvent` into `tx`.
    /// `wake` is a `Arc<dyn Fn() + Send + Sync>` — call it to request a repaint.
    fn start_event_stream(
        &self,
        tx: mpsc::Sender<BackendEvent>,
        wake: WakeFn,
    ) -> Result<(), BackendError>;

    /// Configures EWMH / Win32 properties so the window behaves as a dock.
    /// `window_id`: native handle (XID on X11, HWND on Windows).
    fn setup_dock_window(
        &self,
        window_id: u64,
        position: DockPosition,
    ) -> Result<(), BackendError>;

    /// Updates `_NET_WM_STRUT_PARTIAL` (X11) or `APPBARDATA` (Windows) to reserve screen space.
    fn set_strut(&self, reservation: StrutReservation) -> Result<(), BackendError>;

    /// Returns current monitor layout (position, scale, work area).
    fn screen_info(&self) -> Result<ScreenInfo, BackendError>;

    /// Activates / raises a window by its native ID.
    fn activate_window(&self, window_id: WindowId) -> Result<(), BackendError>;

    /// Requests graceful close (WM_DELETE_WINDOW / WM_CLOSE).
    fn close_window(&self, window_id: WindowId) -> Result<(), BackendError>;

    /// Minimizes a window (WM_STATE iconic / SW_MINIMIZE).
    fn minimize_window(&self, window_id: WindowId) -> Result<(), BackendError>;

    /// Returns a snapshot of all currently mapped, non-dock windows.
    fn list_windows(&self) -> Result<Vec<WindowInfo>, BackendError>;
}
```

**Usage in UI:**  
Store `Arc<dyn DesktopBackend>` in `DockApp`. Call methods from the main thread only (they are cheap; heavy lifting happens in the event thread started by `start_event_stream`).

---

### `AppCatalog` — Application Metadata & Lookup

Implemented by `DesktopIndex` (Linux) and `WindowsCatalog` (Windows).  
Unified type alias: **`AppIndex`** (re-exported from `dockcraft_platform`).

```rust
pub trait AppCatalog {
    /// Human-readable name for an app_id (used in tooltips, menus).
    fn label(&self, app_id: &str) -> Option<String>;

    /// Icon theme name or path (Freedesktop on Linux, `.ico`/resource on Windows).
    fn icon_name(&self, app_id: &str) -> Option<String>;

    /// True if the app_id exists in the catalog (used by IPC `dock.pin` validation).
    fn is_installed(&self, app_id: &str) -> bool;
}
```

**Extended methods available on concrete `AppIndex` (not in trait, but guaranteed on both platforms):**

| Method | Description |
|--------|-------------|
| `AppIndex::load() -> Arc<Self>` | Loads system + user application directories. |
| `AppIndex::from_dirs(dirs: Vec<PathBuf>) -> Arc<Self>` | Custom directories (used in tests). |
| `.get(id: &str) -> Option<Arc<AppEntry>>` | Lookup by id (`firefox.desktop`, `Firefox.lnk`, or stem `firefox`). |
| `.entries() -> Vec<Arc<AppEntry>>` | All applications. |
| `.apps_by_category() -> Vec<(MainCategory, Vec<Arc<AppEntry>>)>` | Pre-grouped & sorted for the launcher menu. |
| `.reload()` | Rescans directories (triggered by `dock.reload` IPC). |

---

## 2. Unified Data Types

| Type | Linux backing | Windows backing | Purpose |
|------|---------------|-----------------|---------|
| `AppIndex` | `DesktopIndex` | `WindowsCatalog` | Application catalog (entry point). |
| `AppEntry` | `DesktopEntry` | `AppEntry` (win32) | Single `.desktop` / `.lnk` metadata. |
| `MainCategory` | `desktop_entry::MainCategory` | `win32::catalog::MainCategory` | Enum: `Development`, `Internet`, `Multimedia`, … |
| `WindowId` | `u32` (XID) | `u64` (HWND) | Opaque native window handle. |
| `WindowInfo` | `x11::WindowInfo` | `win32::WindowInfo` | Snapshot: id, title, app_id, pid, minimized, rect. |
| `BackendEvent` | Enum (WindowOpened, WindowClosed, ActiveWindowChanged, MonitorChanged, WindowsSnapshot) | | Push-based events from backend thread. |

**`AppEntry` common fields:**

```rust
pub struct AppEntry {
    pub id: String,           // "firefox.desktop" / "Firefox.lnk"
    pub name: String,         // "Firefox"
    pub generic_name: Option<String>,
    pub exec: String,         // raw Exec= line (Linux) / target path (Windows)
    pub icon: Option<String>, // icon theme name or path
    pub no_display: bool,
    pub startup_wm_class: Option<String>, // Linux only
    pub categories: Vec<String>,          // Freedesktop tags (Linux) / heuristic (Windows)
    pub actions: Vec<AppAction>,          // Desktop Actions (Linux) / jumplist (Windows)
}
```

---

## 3. IPC Transport Abstraction

**Module:** `dockcraft_platform::ipc_transport` (re-exports the correct platform module).

```rust
// Same signatures on Unix (Unix socket) and Windows (Named pipe)
pub fn default_socket_path() -> PathBuf;
pub fn serve<H: Handler>(path: &Path, handler: Arc<H>) -> io::Result<JoinHandle<()>>;
pub fn request(path: &Path, cmd: &Command, timeout: Duration) -> Result<Value, ClientError>;
```

**Shared types (re-exported from `dockcraft_core::ipc`):**
- `Command` — `Pin`, `Unpin`, `Badge`, `Bounce`, `Reload`, `State`, `Quit`, `Prefs`.
- `Handler` trait — implement to handle incoming commands.
- `ClientError`, `RpcError`, `parse_reply`, `serve_lines`.

**UI Integration (in `DockApp::new`):**

```rust
if let Some(path) = &socket_path {
    let handler = Arc::new(MyHandler { ... });
    ipc_transport::serve(path, handler)?; // Works on both platforms
}
```

---

## 4. Launch & Utility Functions (Re-exported)

```rust
// In dockcraft_platform::launch (Linux) / win32::launch (Windows)
pub fn launch_entry(entry: &AppEntry, env: Option<&[(&str, &str)]>, files: &[PathBuf]) -> Result<()>;
pub fn spawn_detached(cmd: &[String]) -> Result<()>;
pub fn open_path(path: &Path) -> Result<()>;

// In dockcraft_platform::split_command (Linux: split_exec, Windows: launch::split_command)
pub fn split_command(s: &str) -> Vec<String>; // Parses Exec= line / command string
```

---

## 5. Platform-Specific Stubs (for conditional compilation)

These exist **only** to let UI code compile on all targets without `#[cfg]`.

```rust
// In dockcraft_platform::desktop_entry (Windows stub)
pub fn split_exec(_: &str) -> Vec<String> { vec![] }

// In dockcraft_platform::trash (Windows stub)
pub fn is_empty() -> bool { true }
pub fn empty() -> Result<(), String> { Ok(()) }
```

**UI code can call them unconditionally** (they no-op on Windows).

---

## 6. Correct Usage Patterns for UI Developers

### ✅ Do This

```rust
use dockcraft_platform::{AppIndex, DesktopBackend, BackendEvent, StrutReservation, launch, split_command};
use dockcraft_core::ipc::{Command, Handler};

// 1. Create backend once at startup
let index = AppIndex::load();
let backend = create_backend(index.clone())?;

// 2. Use trait methods only
backend.start_event_stream(tx, wake)?;
backend.setup_dock_window(native_id, position)?;
backend.set_strut(reservation)?;

// 3. Query catalog via trait + concrete methods
let entry = index.get("firefox.desktop");
let categories = index.apps_by_category();

// 4. Launch apps via abstraction
launch::launch_entry(&entry, None, &[])?;
split_command(&config.launcher_command);

// 5. IPC via transport abstraction
ipc_transport::serve(&path, handler)?;
```

### ❌ Never Do This

```rust
// ❌ Direct platform imports
use dockcraft_platform::x11::X11Backend;
use dockcraft_platform::win32::WindowsBackend;
use dockcraft_platform::win32::catalog::WindowsCatalog;

// ❌ Platform-specific types
use dockcraft_platform::desktop_entry::DesktopIndex;
use dockcraft_platform::x11::WindowInfo as X11WindowInfo;

// ❌ Syscalls / raw handles
x11rb::connection::Connection::connect(...)
windows::Win32::UI::Shell::SHGetFileInfoW(...)
```

---

## 7. Adding a New Platform (Checklist)

If you implement `WaylandBackend` or a new OS:

1.  Implement `DesktopBackend` in `src/<platform>/mod.rs`.
2.  Implement `AppCatalog` for your catalog type.
3.  Define `MainCategory` enum (can reuse the Linux one).
4.  Add `pub mod <platform>;` in `src/lib.rs` with `#[cfg(...)]`.
5.  Extend `create_backend` with a new `#[cfg(...)]` arm.
6.  Re-export your catalog as `AppIndex` and entry as `AppEntry` in the `#[cfg(...)]` block.
7.  Add stub modules (`desktop_entry`, `trash`, `icons`, `launch`) for the *other* platforms so UI compiles.
8.  Implement `ipc_transport` (named pipe, socket, etc.) with identical signatures.
9.  Run `cargo check --target <new-target> --workspace`.

---

## 8. Quick Reference: Cargo Features

| Feature | Crate | Effect |
|---------|-------|--------|
| `x11` | `dockcraft-platform` | Enables `x11` module (default on Linux). |
| `wayland` | `dockcraft-platform` | Enables `wayland` module. |
| `wgpu` / `glow` | `dockcraft-ui` | Renderer backend for `eframe`. |

---

*Generated from the codebase as of the post-refactor architecture (commit restoring Windows support + unified abstraction).*