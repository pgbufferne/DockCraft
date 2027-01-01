# DockCraft — Platform Abstraction Layer Reference

Public API of `dockcraft-platform` that UI code (`dockcraft-ui`) is allowed to use, **verified against the code**.
**Rule:** UI code never imports `x11::`, `win32::`, `wayland::` or `desktop_entry::DesktopIndex`, and never calls a platform API directly. Everything goes through the traits and aliases re-exported at the root of `dockcraft_platform` (and the shared types of `dockcraft_core`).

Source of truth, in case this document drifts: `crates/dockcraft-platform/src/backend.rs` (trait + types) and `crates/dockcraft-platform/src/lib.rs` (aliases, `create_backend`, stubs).

---

## 1. `DesktopBackend` — window-manager integration

Implemented by `X11Backend`, `WindowsBackend`, `WaylandBackend` (foreign-toplevel window list + layer-shell docking, wlroots-like compositors), `GnomeBackend` (window list from the GNOME Shell bridge, docking delegated to X11 / XWayland). Created once, at startup:

```rust
let index: Arc<AppIndex> = AppIndex::load();
let backend: Arc<dyn DesktopBackend> = dockcraft_platform::create_backend(index.clone())?;
```

`create_backend(index)` is `create_backend_with(index, BackendChoice::Auto)`. Selection rule (Linux), in order:

1. **Explicit choice**: `--backend x11|wayland|gnome`, else `DOCKCRAFT_BACKEND=x11|wayland|gnome` (the CLI wins; an unknown value is an error). No silent fallback: a forced `wayland` fails with `Unsupported` when the compositor lacks `zwlr_layer_shell_v1` (a missing `zwlr_foreign_toplevel_management_v1` only removes the window list, with a warning).
2. **Wayland**, only if `WAYLAND_DISPLAY` is set **and** the compositor advertises both `zwlr_layer_shell_v1` and `zwlr_foreign_toplevel_management_v1` (read from `Capabilities`: `struts` and `window_list`).
3. **GNOME bridge** otherwise, if `WAYLAND_DISPLAY` is set and `org.dockcraft.Shell1` answers with API version 2.
4. **X11** otherwise (XWayland included). Without `DISPLAY` this is an explicit `Connection` error. winit is compiled with its X11 platform only, so the `eframe` window is an X11 / XWayland window.

On Windows only `Auto` is accepted (`x11` / `wayland` / `gnome` → `Unsupported`).

```rust
pub trait DesktopBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities;                       // struts / input_region / window_list / minimize / positioning

    fn screen_info(&self) -> Result<ScreenInfo>;                  // monitors + virtual screen size, physical px
    fn setup_dock_window(&self, window: NativeWindowId, edge: DockPosition) -> Result<()>;
    /// Provided method (no-op): removes the native borders and rounded corners of a secondary window (Windows).
    fn setup_popup_window(&self, window: NativeWindowId) -> Result<()>;
    /// Provided method (`Ok(false)`): same, looking the window up by title. `true`: found and set up.
    fn setup_popup_window_by_title(&self, title: &str) -> Result<bool>;
    /// Provided method (no-op): the resting bar, in physical pixels local to the dock surface, for intelligent hiding (Wayland, `dockcraft_dock_v1`).
    fn set_dodge_rect(&self, window: NativeWindowId, rect: Option<PxRect>) -> Result<()>;
    fn window_geometry(&self, window: NativeWindowId) -> Result<PxRect>;   // what the WM really applied (only meaningful if `positioning`)
    fn place_window(&self, window: NativeWindowId, rect: PxRect) -> Result<()>;
    fn reserve_space(&self, window: NativeWindowId, strut: Option<StrutReservation>) -> Result<()>; // None = release
    fn set_input_region(&self, window: NativeWindowId, region: Option<&[PxRect]>) -> Result<()>;    // None = whole window

    fn snapshot(&self) -> Result<DesktopSnapshot>;                // windows + active window (+ its geometry) + background apps
    fn start_event_stream(&self, tx: Sender<BackendEvent>, wake: WakeFn) -> Result<()>;

    fn activate_window(&self, id: WindowId) -> Result<()>;        // also restores a minimized window
    fn minimize_window(&self, id: WindowId) -> Result<()>;
    fn close_window(&self, id: WindowId) -> Result<()>;           // polite close (X11: _NET_CLOSE_WINDOW)

    /// Visible normal windows, bottom to top, without the dock. Provided method: empty when the platform does not expose stacking.
    /// Treat the result as opaque: under `dockcraft-wm` it is a sentinel (see "Stacking order" below).
    fn stacking_order(&self) -> Result<Vec<WindowId>>;
    /// Puts the still-existing windows back in that order (bottom to top) without moving focus. Provided method: no-op.
    fn restore_stacking(&self, order: &[WindowId]) -> Result<()>;
    fn window_icon(&self, id: WindowId, min_size: u32) -> Result<Option<IconImage>>;

    /// Hint: rectangle, in physical pixels local to the `dock_window` surface, of the dock icon that stands for window `id`.
    /// The compositor uses it as the target of the minimise animation (Wayland: `zwlr_foreign_toplevel_handle_v1.set_rectangle`).
    /// Provided method: defaults to `Ok(())` — a mere hint must never make a backend that ignores it fail.
    fn set_window_icon_geometry(&self, id: WindowId, dock_window: NativeWindowId, rect: PxRect) -> Result<()>;

    /// Snapshot of a window's content, scaled to fit `max_w` x `max_h` (X11: `GetImage` on the client window / Windows: `PrintWindow` / Wayland: `ext-image-copy-capture-v1`).
    /// Provided method: defaults to `Ok(None)` for backends without thumbnails. Also `None` when the window is gone or not capturable (minimized, hidden).
    fn window_thumbnail(&self, id: WindowId, max_w: u32, max_h: u32) -> Result<Option<IconImage>>;

    /// Global "is any mouse button currently pressed?" probe, polled by the UI's magnifier loop.
    /// Provided method: defaults to `false` on backends that cannot probe the pointer.
    fn any_pointer_button_down(&self) -> bool;
}
```

### Types (all in `dockcraft_platform::backend`, re-exported at the crate root)

| Type | Notes |
|------|-------|
| `NativeWindowId = u64` | The **dock's own** window: XID (X11, and GNOME through XWayland), `HWND as usize` (Windows) or the layer-shell surface id (Wayland). The UI gets it from `raw-window-handle` (`Xcb` / `Xlib` / `Win32`) or from `LayerHost::native_window_id()`. |
| `WakeFn = Arc<dyn Fn() + Send + Sync>` | Called by the event thread after pushing an event, to request a repaint. |
| `ScreenInfo { size, monitors }` | `monitors: Vec<MonitorInfo { name, rect: PxRect, primary }>`; `.primary()`. |
| `StrutReservation` | Build with `StrutReservation::for_edge(edge, thickness, monitor, screen)` — values are measured from the **virtual-screen** edge, not the monitor's. |
| `DesktopSnapshot` | `{ windows: Vec<WindowInfo>, active: Option<WindowId>, active_geometry: Option<PxRect>, background_apps: Vec<String> }`. `active_geometry` feeds the `IntelligentDodge` hide mode; `background_apps` lists **application ids** (the same strings as `WindowInfo.app_id`, see §2) of applications that are running without any visible window (systray / tray-only apps such as Discord, Steam, Spotify, Teams, Claude…). The UI uses it to keep their icons in the "running" zone with a subdued dot. |
| `BackendEvent` | `Snapshot(DesktopSnapshot)` · `ActiveGeometry(Option<PxRect>)` (light path: the active window moved/resized) · `ScreenChanged`. |
| `Capabilities` | `{ struts, input_region, window_list, minimize, positioning }` — lets the UI degrade gracefully. `positioning`: the dock chooses its window position and can read back where it landed (`place_window` + `window_geometry`): `true` on X11 and Windows, `false` on GNOME. On Wayland it is `true` when `struts` holds and the overlap with the active window can be known (`dockcraft_dock_v1`, or failing that the foreign-toplevel manager: maximized / fullscreen). On Wayland, `struts` means `zwlr_layer_shell_v1` (exclusive zone), `input_region` is always `true`, and `window_list` / `minimize` need `zwlr_foreign_toplevel_management_v1`. On GNOME: `struts = false`, `input_region` follows the XWayland backend, `window_list` / `minimize` are `true`. |
| `BackendChoice` | `Auto` (default) · `X11` · `Wayland` · `Gnome`; `FromStr` accepts `auto`/`x11`/`wayland`/`gnome`. Pass it to `create_backend_with`. |
| `IconImage` | RGBA 8-bit, **premultiplied alpha**. |
| `BackendError` | `Connection` · `Protocol` · `Unsupported { backend, feature }` · `NoSuchWindow` · `Io`. |

`WindowId`, `WindowInfo`, `DockPosition`, `PxRect` are **not** platform types: they live in `dockcraft_core`
(`WindowId(pub u64)`, `WindowInfo { id, title, wm_class, wm_instance, gtk_app_id, pid, app_id, desktop, minimized, demands_attention }`).

### Backend contract (what the UI relies on)

- Coordinates are **physical pixels**, absolute (virtual screen), except `set_input_region`, `set_dodge_rect` and `set_window_icon_geometry`, which are local to the dock surface. The UI converts from egui points.
- `snapshot()` / events list only "normal" top-level windows, in mapping order, and **must exclude the dock's own windows**
  (menus, launcher, preferences) — X11 does it by `_NET_WM_PID == our pid`.
- `background_apps` only contains application ids the backend can positively identify as tray-only / background apps: a live process, no visible window, and a catalog entry it can relaunch (on Windows: an application with a Start Menu shortcut, plus Teams). It never invents ids.
- Windows backend: a window is only reported if the dock can draw an icon for it. Windows whose id comes from a Start Menu shortcut are always kept; the others need a UWP / packaged-app identity, an icon embedded in the executable, or an icon set on the window itself (`toplevel::has_own_icon`). This keeps console tools and helpers without an icon out of the dock.
- `start_event_stream` coalesces bursts (≈25 ms) and sends a `Snapshot` only if it differs from the previous one.
- When `capabilities().positioning` is `false` (GNOME, or a Wayland compositor that cannot report overlap) the UI still calls `place_window` and `reserve_space`, but skips the measure/re-ask loop and takes the requested rectangle as the actual one. It also replaces `IntelligentDodge` with auto-hide and live thumbnails with the window list.
- `place_window` is a *request*: the WM may move or resize the window. The UI therefore measures `window_geometry` for a few
  seconds after each placement, re-asks if needed, and centres the strip on the monitor from the **measured** position.
- `set_window_icon_geometry` takes a rectangle in physical pixels **local to the dock surface**. It is called by the Wayland host path once the icon layout has settled, and returns `NoSuchWindow` while the backend does not know the window yet; the UI simply retries. **Known gap:** `sync_icon_geometry` (`dockcraft-ui/src/app/hosted.rs`) currently adds the window origin and therefore passes absolute coordinates.
- `any_pointer_button_down` must be **non-blocking** and side-effect free; the UI calls it at frame rate while a magnification animation is in flight. On Wayland and GNOME (provided method) it returns `false`.
- `window_thumbnail` is best-effort: it returns `Ok(None)` rather than an error when the window disappeared between the snapshot and the call. The UI caches the last good thumbnail and shows a placeholder if the call fails twice in a row.
- Methods are cheap and may be called from any thread (`Send + Sync`); the UI calls them from its main thread and from the icon/thumbnail worker (`window_icon`, `window_thumbnail`).

### Stacking order (used by the live preview)

The UI records `stacking_order()` before the first preview activation and calls `restore_stacking` when the preview moves on, is cancelled or ends with a click, **before** activating the final window. Restoring is best effort: windows that are gone are skipped, and windows opened meanwhile are not part of the list.

| Platform | `stacking_order` | `restore_stacking` |
|----------|------------------|--------------------|
| X11 | `_NET_CLIENT_LIST_STACKING`, filtered like `snapshot()`, minimized windows removed. | Raises each window from bottom to top with `_NET_RESTACK_WINDOW` (source = pager) when listed in `_NET_SUPPORTED`, else `ConfigureWindow(stack_mode = Above)`. Muffin / Mutter ignore the latter for inactive applications. |
| Windows | `EnumWindows` (top to bottom) filtered like `snapshot()`, minimized windows removed, then reversed. | `SetWindowPos` from the top down, each window placed below the previous one (`SWP_NOMOVE \| SWP_NOSIZE \| SWP_NOACTIVATE`). Hung and always-on-top windows are skipped; elevated windows may refuse. Calls are synchronous so that the following activation is ordered after them. |
| Wayland (`dockcraft-wm`) | Private protocol `dockcraft_dock_v1` v2: sends `save_stacking`, the compositor keeps the Z order. Returns the sentinel `[WindowId(u64::MAX)]`, not a window list. | Sends `restore_stacking` if `order` contains the sentinel. The compositor keeps the saved order until the next save, leaves focus and minimized state alone, and keeps newer windows on top. |
| Wayland (generic compositors, or protocol v1) | Empty (standard protocols do not expose stacking). | No-op. The preview falls back to re-activating the original window. |

### Linux / GNOME (Mutter)

GNOME implements neither `zwlr_layer_shell_v1` nor `zwlr_foreign_toplevel_management_v1`. `GnomeBackend` (feature `gnome`, on by default) talks to the GNOME Shell extension `dockcraft-bridge@dockcraft.local`, whose sources are in [`Gnome/`](../Gnome/), over the session bus (`org.dockcraft.Shell1`, API version 2). The mapping is described in [`GNOME-BRIDGE.md`](GNOME-BRIDGE.md).

- The bridge provides the window list, the active window geometry and the actions `activate` / `minimize` / `close`. Icons are resolved from the application catalog.
- `screen_info`, `setup_dock_window`, `window_geometry`, `place_window` and `set_input_region` are delegated to an X11 backend (XWayland). Without it they return `Unsupported`.
- `reserve_space(None)` succeeds; `reserve_space(Some(..))` returns `Unsupported`.
- No thumbnails, stacking order or pointer probe (provided methods).
- When the bridge disappears (screen lock), `snapshot()` keeps the last known state.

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
| `AppIndex::load() -> Arc<Self>` | System + user directories. On Windows it also lists the UWP / Store apps of the shell's « Applications » folder (`from_dirs` does not: it is meant for tests). |
| `AppIndex::from_dirs(dirs: Vec<PathBuf>) -> Self` | **Not** an `Arc` — wrap it yourself (`Arc::new`). Used by tests. |
| `.reload()` | Rescans; used by `dock.reload` and "Rafraîchir la liste des applications". |
| `.entries() -> Vec<Arc<AppEntry>>` | All entries (includes `no_display` ones: filter them for menus). |
| `.get(id) -> Option<Arc<AppEntry>>` | Linux: `firefox.desktop`, `firefox`, or an absolute path. Windows: `Mozilla Firefox.lnk`, a bare name (`firefox`, `calculatrice`), an executable path or `shell:AppsFolder\<AUMID>`; case and `.lnk` / `.exe` / `.desktop` suffixes are ignored. |
| `.apps_by_category() -> Vec<(MainCategory, Vec<Arc<AppEntry>>)>` | Non-empty groups, display order, apps sorted by name, `no_display` excluded. |

### Application ids

An application id is the `AppEntry.id` string produced by the catalog; `WindowInfo.app_id` carries the same string for the windows the backend could attach to a catalog entry. Store and compare ids **verbatim**: UI code never builds them by hand.

| Platform | Source | Canonical id |
|----------|--------|--------------|
| Linux | desktop file | `firefox.desktop` |
| Windows | Start Menu shortcut | `Mozilla Firefox.lnk` |
| Windows | any other executable (synthetic entry) | `C:\Apps\MailCraft\MailCraft.exe`; Store execution alias: the file name alone (`SnippingTool.exe`) |
| Windows | UWP / Store app | `shell:AppsFolder\<AUMID>`, e.g. `shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App` |

`normalize_app_id` (`model.rs`) is applied to every id read from `config.toml` or the CLI. Linux appends `.desktop` when it is missing. Windows keeps the id verbatim and only strips a legacy `.desktop` suffix, so a configuration inherited from the Linux version still works and is rewritten in the new form the next time the dock saves it.

UWP apps need a word: all their windows are hosted by `ApplicationFrameHost.exe`, so the Windows backend identifies them by AUMID. The id doubles as the launch target (`launch_entry` runs it through `ShellExecuteExW`) and as the icon name (`icons::resolve_icon` accepts it), which is why a UWP app can be pinned, kept among the recently closed apps and listed in the launcher like any other.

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

## 4. Launch, icons, trash & autostart (same API on both platforms)

```rust
use dockcraft_platform::{launch, split_command, icons, trash, autostart};

launch::launch_entry(&entry, action: Option<&str>, files: &[PathBuf]) -> io::Result<()>;  // action = Desktop Action id
launch::spawn_detached(argv: &[String]) -> io::Result<()>;
launch::open_path(path: &Path) -> io::Result<()>;
launch::open_trash() -> io::Result<()>;                       // xdg-open trash:/// · shell:RecycleBinFolder
split_command(line: &str) -> Vec<String>;                     // Exec= / launcher_command parsing
icons::detect_icon_theme() -> String;
icons::resolve_icon(name: &str, size_px: u32, theme: &str) -> Option<IconImage>;
```

On Windows, `resolve_icon` accepts an icon location (`file,index`), a file or shortcut path, a Freedesktop name mapped to a system icon, or `shell:AppsFolder\<AUMID>` for a UWP / Store app.

**`autostart` module** — native "launch DockCraft at login" support, toggled from the Preferences window:

```rust
pub fn is_enabled() -> bool;                                  // cheap; reads the file / registry value
pub fn enable() -> io::Result<()>;                            // creates the entry if missing
pub fn disable() -> io::Result<()>;                           // removes it; Ok(()) if already absent
pub fn current_exe_entry() -> io::Result<PathBuf>;            // Linux: ~/.config/autostart/dockcraft.desktop
                                                              // Windows: path to the value under
                                                              //   HKCU\Software\Microsoft\Windows\CurrentVersion\Run
```

Implementation notes:
- **Linux**: writes/removes `~/.config/autostart/dockcraft.desktop` (XDG Autostart spec, `Hidden=true` handled). Honors `$XDG_CONFIG_HOME`.
- **Windows**: writes/removes the `DockCraft` value under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, quoting the exe path.
- **Other targets** (neither Linux nor Windows): all functions are present; `enable` / `disable` return `io::ErrorKind::Unsupported` and `is_enabled` returns `false`, so the Preferences toggle is disabled with a tooltip.
- Calls are idempotent and safe to run from the UI thread (they touch the filesystem/registry once per call).

**`trash` module**: `trash::is_empty() -> bool` and `trash::empty()`. Linux works on the Freedesktop trash and returns `io::Result<()>`; Windows works on the Recycle Bin of all drives (`SHQueryRecycleBinW` / `SHEmptyRecycleBinW`, blocking, no confirmation) and returns `Result<(), String>`. Callers must only rely on `Display` of the error.

**Windows-only stub** (so shared UI code compiles without `#[cfg]`): `desktop_entry::split_exec` (returns `[]` — call `split_command` instead).

---

## 5. Usage patterns

### Do

```rust
use dockcraft_platform::{AppIndex, DesktopBackend, BackendEvent, StrutReservation, WakeFn,
                         ipc_transport, launch, split_command, autostart};
use dockcraft_core::ipc::{Command, Handler};

let index = AppIndex::load();
let backend = dockcraft_platform::create_backend(index.clone())?;
backend.start_event_stream(tx, wake)?;
backend.setup_dock_window(native_id, position)?;            // native_id from raw-window-handle
backend.reserve_space(native_id, Some(strut))?;             // None when the dock auto-hides
ipc_transport::serve(&path, handler)?;
launch::launch_entry(&entry, None, &[])?;

// Hover preview (dual-mode)
if let Some(img) = backend.window_thumbnail(id, 320, 180)? { /* show it */ }

// Magnifier loop
let pressed = backend.any_pointer_button_down();

// Preferences > "Launch at login"
if autostart::is_enabled() { autostart::disable()?; } else { autostart::enable()?; }
```

### Don't

```rust
use dockcraft_platform::x11::X11Backend;                    // direct backend
use dockcraft_platform::win32::catalog::WindowsCatalog;     // platform type
use dockcraft_platform::desktop_entry::DesktopIndex;        // use AppIndex
x11rb::connection::Connection::connect(..);                 // raw syscalls
std::process::Command::new("xdg-open")                      // bypasses launch::open_path
    .arg("~/.config/autostart/dockcraft.desktop");          // bypasses autostart::
```

---

## 6. Adding a platform — checklist

1. Implement `DesktopBackend` (every required method of §1, and the provided ones the platform supports) in `src/<platform>/mod.rs`; report honest `capabilities()` (including `positioning`).
2. Implement `AppCatalog` and the inherent methods of §2 on your catalog; define a `MainCategory` with `label()`.
3. Add `pub mod <platform>;` in `lib.rs` under `#[cfg(..)]`; extend `create_backend`.
4. Re-export the catalog as `AppIndex` and the entry as `AppEntry`; provide `launch`, `icons`, `split_command`, `trash`, `autostart` with the signatures of §4 (stubs are fine — `Unsupported` is the expected error kind for `autostart` on an unsupported target).
5. Provide `ipc_transport` with the signatures of §3.
6. Ensure windows of the dock's own process are excluded from `snapshot()` / events, and that `background_apps` only contains application ids the backend can positively identify.
7. `cargo check --workspace` on every supported target, and run the backend smoke test (`tests/x11_smoke.rs` is the model: a fake WM + assertions on what the backend sends, including `background_apps` population and `any_pointer_button_down` toggling).

## 7. Cargo features

| Feature | Crate | Effect |
|---------|-------|--------|
| `x11` (default) | `dockcraft-platform` | `x11` module, Linux. |
| `gnome` (default) | `dockcraft-platform` | `gnome` module (D-Bus bridge client, `zbus`), Linux. |
| `wayland` | `dockcraft-platform` (+ `dockcraft`) | `wayland` module (foreign-toplevel) and, in the `dockcraft` binary, the `dockcraft-layer-host` surface that docks the bar with `wlr-layer-shell`. Build with `cargo build --release --features wayland`. |
| `wgpu` + `glow` (both on by default) | `dockcraft-ui` | Renderers for `eframe`. The one used at run time is `render.backend` in `config.toml` (default `glow`, much lighter; `--renderer glow\|wgpu` overrides it for one run). If glow fails at startup (error, panic or a start that never completes), the `dockcraft` binary records `wgpu` in `config.toml` and relaunches (`renderer.rs`). |
