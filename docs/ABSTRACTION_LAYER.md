# DockCraft — Platform Abstraction Layer Reference

Public API of `dockcraft-platform` that UI code (`dockcraft-ui`) is allowed to use, **verified against the code**.
**Rule:** UI code never imports `x11::`, `win32::`, `wayland::` or `desktop_entry::DesktopIndex`, and never calls a platform API directly. Everything goes through the traits and aliases re-exported at the root of `dockcraft_platform` (and the shared types of `dockcraft_core`).

Source of truth, in case this document drifts: `crates/dockcraft-platform/src/backend.rs` (trait + types) and `crates/dockcraft-platform/src/lib.rs` (aliases, `create_backend`, stubs).

---

## 1. `DesktopBackend` — window-manager integration

Implemented by `X11Backend`, `WindowsBackend`, `WaylandBackend` (stub). Created once, at startup:

```rust
let index: Arc<AppIndex> = AppIndex::load();
let backend: Arc<dyn DesktopBackend> = dockcraft_platform::create_backend(index.clone())?;
```

`create_backend` (Linux): Wayland if `WAYLAND_DISPLAY` is set **and** `DISPLAY` is not, otherwise X11 (XWayland included).

```rust
pub trait DesktopBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities;                       // struts / input_region / window_list / minimize

    fn screen_info(&self) -> Result<ScreenInfo>;                  // monitors + virtual screen size, physical px
    fn setup_dock_window(&self, window: NativeWindowId, edge: DockPosition) -> Result<()>;
    fn window_geometry(&self, window: NativeWindowId) -> Result<PxRect>;   // what the WM really applied
    fn place_window(&self, window: NativeWindowId, rect: PxRect) -> Result<()>;
    fn reserve_space(&self, window: NativeWindowId, strut: Option<StrutReservation>) -> Result<()>; // None = release
    fn set_input_region(&self, window: NativeWindowId, region: Option<&[PxRect]>) -> Result<()>;    // None = whole window

    fn snapshot(&self) -> Result<DesktopSnapshot>;                // windows + active window (+ its geometry)
    fn start_event_stream(&self, tx: Sender<BackendEvent>, wake: WakeFn) -> Result<()>;

    fn activate_window(&self, id: WindowId) -> Result<()>;        // also restores a minimized window
    fn minimize_window(&self, id: WindowId) -> Result<()>;
    fn close_window(&self, id: WindowId) -> Result<()>;           // polite close (X11: _NET_CLOSE_WINDOW)
    fn window_icon(&self, id: WindowId, min_size: u32) -> Result<Option<IconImage>>;
}
```

### Types (all in `dockcraft_platform::backend`, re-exported at the crate root)

| Type | Notes |
|------|-------|
| `NativeWindowId = u64` | The **dock's own** window: XID (X11) or `HWND as usize` (Windows). The UI gets it from `raw-window-handle` (`Xcb` / `Xlib` / `Win32`). |
| `WakeFn = Arc<dyn Fn() + Send + Sync>` | Called by the event thread after pushing an event, to request a repaint. |
| `ScreenInfo { size, monitors }` | `monitors: Vec<MonitorInfo { name, rect: PxRect, primary }>`; `.primary()`. |
| `StrutReservation` | Build with `StrutReservation::for_edge(edge, thickness, monitor, screen)` — values are measured from the **virtual-screen** edge, not the monitor's. |
| `DesktopSnapshot` | `{ windows: Vec<WindowInfo>, active: Option<WindowId>, active_geometry: Option<PxRect> }`. `active_geometry` feeds the `IntelligentDodge` hide mode. |
| `BackendEvent` | `Snapshot(DesktopSnapshot)` · `ActiveGeometry(Option<PxRect>)` (light path: the active window moved/resized) · `ScreenChanged`. |
| `Capabilities` | `{ struts, input_region, window_list, minimize }` — lets the UI degrade gracefully (Wayland stub reports all `false`). |
| `IconImage` | RGBA 8-bit, **premultiplied alpha**. |
| `BackendError` | `Connection` · `Protocol` · `Unsupported { backend, feature }` · `NoSuchWindow` · `Io`. |

`WindowId`, `WindowInfo`, `DockPosition`, `PxRect` are **not** platform types: they live in `dockcraft_core`
(`WindowId(pub u64)`, `WindowInfo { id, title, wm_class, wm_instance, gtk_app_id, pid, app_id, desktop, minimized, demands_attention }`).

### Backend contract (what the UI relies on)

- All coordinates are **physical pixels**, absolute (virtual screen). The UI converts from egui points.
- `snapshot()` / events list only "normal" top-level windows, in mapping order, and **must exclude the dock's own windows**
  (menus, launcher, preferences) — X11 does it by `_NET_WM_PID == our pid`.
- `start_event_stream` coalesces bursts (≈25 ms) and sends a `Snapshot` only if it differs from the previous one.
- `place_window` is a *request*: the WM may move or resize the window. The UI therefore measures `window_geometry` for a few
  seconds after each placement, re-asks if needed, and centres the strip on the monitor from the **measured** position.
- Methods are cheap and may be called from any thread (`Send + Sync`); the UI calls them from its main thread and from the icon worker (`window_icon`).

---

## 2. Application catalog — `AppIndex` / `AppEntry`

`AppIndex` = `DesktopIndex` (Linux) · `WindowsCatalog` (Windows). `AppEntry` = `DesktopEntry` · win32 `AppEntry`.
Both implement `dockcraft_core::AppCatalog`:

```rust
pub trait AppCatalog {
    fn label(&self, app_id: &str) -> Option<String>;
    fn icon_name(&self, app_id: &str) -> Option<String>;
    fn is_installed(&self, app_id: &str) -> bool;
}
```

Inherent methods, identical on both platforms:

| Method | Notes |
|--------|-------|
| `AppIndex::load() -> Arc<Self>` | System + user directories. |
| `AppIndex::from_dirs(dirs: Vec<PathBuf>) -> Self` | **Not** an `Arc` — wrap it yourself (`Arc::new`). Used by tests. |
| `.reload()` | Rescans; used by `dock.reload` and "Rafraîchir la liste des applications". |
| `.entries() -> Vec<Arc<AppEntry>>` | All entries (includes `no_display` ones: filter them for menus). |
| `.get(id) -> Option<Arc<AppEntry>>` | `firefox.desktop`, `firefox`, or an absolute path (Linux). |
| `.apps_by_category() -> Vec<(MainCategory, Vec<Arc<AppEntry>>)>` | Non-empty groups, display order, apps sorted by name, `no_display` excluded. |

Platform-specific (never call from shared UI code): `DesktopIndex::resolve(&WindowHints)` (window → `.desktop`), `WindowsCatalog::resolve_exe(&Path)`.

`MainCategory` has `.label() -> &'static str` (French UI labels). It is **not** re-exported at the crate root: reach it through `apps_by_category()`.

Fields of `AppEntry` the UI uses on both platforms: `id`, `name`, `generic_name: Option<String>`, `icon: Option<String>`,
`no_display: bool`, `actions: Vec<AppAction { id, name, .. }>` (Desktop Actions on Linux, jump-list entries on Windows).

---

## 3. IPC transport

`dockcraft_platform::ipc_transport` is `dockcraft_core::ipc::transport` (Unix socket) on Unix and `win32::pipe` (named pipe) on Windows — same signatures:

```rust
pub fn default_socket_path() -> PathBuf;
pub fn serve<H: Handler>(path: &Path, handler: Arc<H>) -> io::Result<JoinHandle<()>>;
pub fn request(path: &Path, cmd: &Command, timeout: Duration) -> Result<Value, ClientError>;
```

Shared types, in `dockcraft_core::ipc`: `Command` (`Pin`, `Unpin`, `Badge`, `Bounce`, `Reload`, `State`, `Quit`, `Prefs { tab }`),
`Handler` (implement `fn handle(&self, Command) -> Result<Value, RpcError>`), `RpcError`, `ClientError`, `dispatch`, `serve_lines`.
Protocol: JSON-RPC 2.0, one message per line, plus the MCP subset (`initialize`, `tools/list`, `tools/call`).

The UI uses it unconditionally (`ipc_transport::serve` in `DockApp::new`, `ipc_transport::request(.., Command::State, ..)` for the "à l'écoute" indicator in the preferences).

---

## 4. Launch & utilities (same API on both platforms)

```rust
use dockcraft_platform::{launch, split_command, icons, trash};

launch::launch_entry(&entry, action: Option<&str>, files: &[PathBuf]) -> io::Result<()>;  // action = Desktop Action id
launch::spawn_detached(argv: &[String]) -> io::Result<()>;
launch::open_path(path: &Path) -> io::Result<()>;
launch::open_trash() -> io::Result<()>;                       // xdg-open trash:/// · shell:RecycleBinFolder
split_command(line: &str) -> Vec<String>;                     // Exec= / launcher_command parsing
icons::detect_icon_theme() -> String;
icons::resolve_icon(name: &str, size_px: u32, theme: &str) -> Option<IconImage>;
```

**Windows-only stubs** (so shared UI code compiles without `#[cfg]`): `desktop_entry::split_exec` (returns `[]` — call `split_command` instead),
`trash::is_empty() -> bool` (`true`), `trash::empty() -> Result<(), String>` (no-op).
On Linux `trash::empty()` returns `io::Result<()>`: callers must only rely on `Display` of the error.

---

## 5. Usage patterns

### Do

```rust
use dockcraft_platform::{AppIndex, DesktopBackend, BackendEvent, StrutReservation, WakeFn, ipc_transport, launch, split_command};
use dockcraft_core::ipc::{Command, Handler};

let index = AppIndex::load();
let backend = dockcraft_platform::create_backend(index.clone())?;
backend.start_event_stream(tx, wake)?;
backend.setup_dock_window(native_id, position)?;            // native_id from raw-window-handle
backend.reserve_space(native_id, Some(strut))?;             // None when the dock auto-hides
ipc_transport::serve(&path, handler)?;
launch::launch_entry(&entry, None, &[])?;
```

### Don't

```rust
use dockcraft_platform::x11::X11Backend;                    // direct backend
use dockcraft_platform::win32::catalog::WindowsCatalog;     // platform type
use dockcraft_platform::desktop_entry::DesktopIndex;        // use AppIndex
x11rb::connection::Connection::connect(..);                 // raw syscalls
```

---

## 6. Adding a platform — checklist

1. Implement `DesktopBackend` (whole trait, including `window_geometry`, `place_window`, `reserve_space`, `set_input_region`, `snapshot`, `window_icon`) in `src/<platform>/mod.rs`; report honest `capabilities()`.
2. Implement `AppCatalog` and the inherent methods of §2 on your catalog; define a `MainCategory` with `label()`.
3. Add `pub mod <platform>;` in `lib.rs` under `#[cfg(..)]`; extend `create_backend`.
4. Re-export the catalog as `AppIndex` and the entry as `AppEntry`; provide `launch`, `icons`, `split_command`, `trash` with the signatures of §4 (stubs are fine).
5. Provide `ipc_transport` with the signatures of §3.
6. Ensure windows of the dock's own process are excluded from `snapshot()` / events.
7. `cargo check --workspace` on every supported target, and run the backend smoke test (`tests/x11_smoke.rs` is the model: a fake WM + assertions on what the backend sends).

## 7. Cargo features

| Feature | Crate | Effect |
|---------|-------|--------|
| `x11` (default) | `dockcraft-platform` | `x11` module, Linux. |
| `wayland` | `dockcraft-platform` | `wayland` module (stub). |
| `wgpu` (default) / `glow` | `dockcraft-ui` | Renderer for `eframe`. |
