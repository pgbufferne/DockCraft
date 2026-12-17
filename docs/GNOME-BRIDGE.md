# DockCraft — GNOME Shell Bridge (`org.dockcraft.Shell1`)

Reference for the D-Bus interface exported by the GNOME Shell extension `dockcraft-bridge@dockcraft.local`
(`extensions/gnome-shell/dockcraft-bridge@dockcraft.local/`), and its **exact mapping** onto the types of
[`ABSTRACTION_LAYER.md`](ABSTRACTION_LAYER.md) (`DesktopBackend`, `DesktopSnapshot`, `BackendEvent`, `dockcraft_core::WindowInfo`).

**Source of truth** if this document drifts: `extension.js` (interface `IFACE` and `_info()`) for the bridge,
`crates/dockcraft-platform/src/backend.rs` and `crates/dockcraft-core` for the Rust side.

> **Status.** The extension exists; **no Rust client for it exists yet** in `dockcraft-platform`. Sections 4 to 7 describe what such a client
> must do to honour the backend contract. They are a specification, not a description of shipped code.
> The Rust types below are copied from `crates/dockcraft-core/src/model.rs` (`WindowId`, `WindowInfo`) and `crates/dockcraft-core/src/geometry.rs` (`PxRect`);
> the X11 reference values come from `crates/dockcraft-platform/src/x11/windows.rs`.

---

## 1. Why a bridge

GNOME (Mutter) implements neither `zwlr_layer_shell_v1` nor `zwlr_foreign_toplevel_management_v1`, so `WaylandBackend` cannot list windows there.
The extension runs inside the Shell, which knows every window, and republishes the useful part over the session bus.
It provides **window information and window actions only** — not docking, struts, icons, thumbnails or screen layout (see §7). The only screen information it gives is the `scale` factor of each window's monitor (§4), needed to convert logical coordinates to physical pixels (§6).

## 2. Bus, object, versioning

| Item | Value |
|------|-------|
| Bus | session |
| Well-known name | `org.dockcraft.Shell` (owned only while the extension is enabled) |
| Object path | `/org/dockcraft/Shell` |
| Interface | `org.dockcraft.Shell1` |
| Property | `ApiVersion` (`u`, read) — currently `2` |
| Supported GNOME Shell | 46 (tested), 47, 48 (declared in `metadata.json`, untested) |

A client must: check `ApiVersion == 2` after connecting (and refuse any other value: the `ActiveGeometryChanged` payload of version 1 and 2 differ); watch `NameOwnerChanged` for `org.dockcraft.Shell`; and, each time the name (re)appears, call `ListWindows` again.
**API history**

| Version | Changes |
|---------|---------|
| 1 | `ListWindows`, `Activate`, `Minimize`, `Close`, `WindowsChanged`, `ActiveGeometryChanged` with the string `"[x,y,w,h]"` or `"null"`. |
| 2 | `scale` added to every `ListWindows` entry (additive). `ActiveGeometryChanged` carries a JSON object `{"frame":[x,y,w,h],"scale":n}` instead of an array (**breaking** for version 1 clients). A change of monitor scale or layout (`monitors-changed`) now emits `WindowsChanged` and `ActiveGeometryChanged`. |

The name disappears whenever GNOME disables extensions — notably **while the screen is locked** — and when the extension is turned off. This is normal, not an error: the client keeps its last state or shows an empty list until the name returns.

## 3. Interface

```xml
<interface name="org.dockcraft.Shell1">
  <property name="ApiVersion" type="u" access="read"/>
  <method name="ListWindows"><arg type="s" direction="out" name="json"/></method>
  <method name="Activate"><arg type="t" direction="in" name="id"/></method>
  <method name="Minimize"><arg type="t" direction="in" name="id"/></method>
  <method name="Close"><arg type="t" direction="in" name="id"/></method>
  <signal name="WindowsChanged"/>
  <signal name="ActiveGeometryChanged"><arg type="s" name="rect"/></signal>
</interface>
```

| Member | Behaviour |
|--------|-----------|
| `ListWindows() → s` | JSON array of window objects (§4), **in mapping order** (Mutter's stable sequence), all workspaces and monitors. |
| `Activate(t id)` | `Main.activateWindow`: switches workspace and restores the window if minimized. |
| `Minimize(t id)` | Minimizes. |
| `Close(t id)` | Polite close (`Meta.Window.delete`). |
| `WindowsChanged` | Something relevant changed: window added/removed, title, minimized, attention/urgent, skip-taskbar, workspace, focus, active workspace, monitor layout or scale (`monitors-changed`). **Coalesced**: at most one signal per 25 ms. No payload — call `ListWindows`. |
| `ActiveGeometryChanged(s)` | Geometry of the focused (listed) window as a JSON object `{"frame":[x,y,w,h],"scale":n}` (logical pixels, and the scale factor of the window's monitor, §4), or the string `"null"` when no listed window is focused or the focused window is minimized. Despite the argument name `rect`, the payload is the object above. Emitted on focus change, on every `position-changed` / `size-changed` of the focused window (**not coalesced**) and after `monitors-changed`. |

Example payload: `{"frame":[0,32,1920,1048],"scale":1.25}`. Thanks to `scale`, the client converts the geometry without waiting for the next `ListWindows`.

Behaviours to know:

- `Activate` / `Minimize` / `Close` with an unknown or unlisted id are **silent no-ops** (no D-Bus error). The backend cannot return `BackendError::NoSuchWindow` from the reply alone; it may check the id against its last snapshot first.
- Only the windows described by `isListed()` are visible to the bridge: type `NORMAL`, `DIALOG` or `MODAL_DIALOG`, and not `skip_taskbar`. Ids of other windows are refused (no-op).
- The bridge does **not** filter out DockCraft's own windows. The client must drop entries whose `pid` is its own, as the X11 backend does with `_NET_WM_PID`, **except the preferences window** (`dockcraft-prefs`, or a title containing « Réglages du Dock » / « Dock Settings »), which the X11 backend keeps (§6 sketch).
- `t` (uint64) crosses GJS as a JS number: exact up to 2^53, far above Mutter's window ids.

## 4. `ListWindows()` JSON

One object per window:

| Key | JSON type | Source in the Shell | Notes |
|-----|-----------|---------------------|-------|
| `id` | number (integer ≥ 0) | `Meta.Window.get_id()` | Value to pass to `Activate` / `Minimize` / `Close`. Stable for the window's life. |
| `title` | string | `get_title()` | `""` if none. |
| `app_id` | string \| `null` | `Shell.WindowTracker.get_window_app(w).get_id()` | A `.desktop` id such as `firefox.desktop`. `null` when the Shell found no `.desktop` file (it would otherwise invent a fake `window:N` id). |
| `app_name` | string \| `null` | `app.get_name()` | `null` exactly when `app_id` is `null`. |
| `wm_class` | string \| `null` | `get_wm_class()` | |
| `wm_instance` | string \| `null` | `get_wm_class_instance()` | |
| `gtk_app_id` | string \| `null` | `get_gtk_application_id()` | |
| `pid` | number | `get_pid()` | May be `0` if unknown. |
| `minimized` | boolean | `minimized` | |
| `focused` | boolean | `has_focus()` | At most one `true`. |
| `attention` | boolean | `demands_attention \|\| urgent` | |
| `workspace` | number | `get_workspace().index()` | `-1` for a window on all workspaces (or without a workspace). |
| `frame` | `[x, y, w, h]` (4 numbers) | `get_frame_rect()` | **Logical** pixels, virtual-screen coordinates; multiply by `scale` (see §6). `x`/`y` can be negative. |
| `wayland` | boolean | `get_client_type() == WAYLAND` | `false` for XWayland clients. |
| `monitor` | number | `get_monitor()` | Mutter monitor index; may be `-1`. |
| `scale` | number (float, > 0) | `global.display.get_monitor_scale(monitor)` | **API 2.** Logical → physical factor of the window's monitor (`1`, `1.25`, `2`…; fractional values appear with fractional scaling). `1` when `monitor` is `-1` or not a valid monitor index. |

Example:

```json
[
  {"id": 4210, "title": "DockCraft — Mozilla Firefox", "app_id": "firefox.desktop", "app_name": "Firefox",
   "wm_class": "firefox", "wm_instance": "Navigator", "gtk_app_id": null, "pid": 3121,
   "minimized": false, "focused": true, "attention": false, "workspace": 0,
   "frame": [0, 32, 1920, 1048], "wayland": true, "monitor": 0, "scale": 1}
]
```

## 5. Mapping to `dockcraft_core::WindowInfo`

Definition, from `crates/dockcraft-core/src/model.rs`:

```rust
pub type AppId = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WindowId(pub u64);

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: WindowId,
    pub title: String,
    pub wm_instance: Option<String>,
    pub wm_class: Option<String>,
    pub gtk_app_id: Option<String>,
    pub pid: Option<u32>,
    pub app_id: Option<AppId>,
    pub desktop: Option<u32>,
    pub minimized: bool,
    pub demands_attention: bool,
}
```

The column "X11 backend" is what `read_window` in `crates/dockcraft-platform/src/x11/windows.rs` stores; a bridge-backed backend should produce the same values for the same window.

| `WindowInfo` field | Rust type | JSON key (type) | Rule | X11 backend (reference) |
|--------------------|-----------|-----------------|------|-------------------------|
| `id` | `WindowId(u64)` | `id` (number) | `WindowId(id)`. | `WindowId(u64::from(xid))` |
| `title` | `String` | `title` (string, never `null`) | Copy. | `_NET_WM_NAME`, else `WM_NAME`, else `""` |
| `wm_instance` | `Option<String>` | `wm_instance` (string \| `null`) | `null` → `None`. | first part of `WM_CLASS`, `None` if absent or empty |
| `wm_class` | `Option<String>` | `wm_class` (string \| `null`) | `null` → `None`. | second part of `WM_CLASS`, same |
| `gtk_app_id` | `Option<String>` | `gtk_app_id` (string \| `null`) | `null` → `None`. | `_GTK_APPLICATION_ID`, `None` if absent or empty |
| `pid` | `Option<u32>` | `pid` (number) | `0` (unknown) → `None`, otherwise `Some(pid)`. | `_NET_WM_PID`, `None` if absent |
| `app_id` | `Option<AppId>` | `app_id` (string \| `null`) | non-null → verbatim; `null` → resolve (below). | `index.resolve(&WindowHints{..})` → `Some(entry.id)` |
| `desktop` | `Option<u32>` | `workspace` (number, `-1` or ≥ 0) | `-1` → `Some(u32::MAX)`; `n ≥ 0` → `Some(n as u32)`. | raw `_NET_WM_DESKTOP` value |
| `minimized` | `bool` | `minimized` (boolean) | Copy. | `_NET_WM_STATE_HIDDEN` |
| `demands_attention` | `bool` | `attention` (boolean) | Rename. | `WM_HINTS` urgency bit or `_NET_WM_STATE_DEMANDS_ATTENTION` |

Details that matter:

- **`desktop` and `workspace = -1`.** The X11 backend stores the raw first word of `_NET_WM_DESKTOP` (`words(&r_desktop).first().copied()`), without special-casing it. A window on all desktops therefore has `desktop = Some(0xFFFF_FFFF)` (`Some(u32::MAX)`, the EWMH value), and `desktop = None` only when the property is absent. The bridge follows the same convention: `-1` → `Some(u32::MAX)`, `n ≥ 0` → `Some(n as u32)` (both are 0-based, like EWMH). Limit: the bridge also sends `-1` for a window without any workspace, where X11 would give `None`; the two cases cannot be told apart from the JSON. `DockModel` never reads `desktop` (`model.rs`), so this has no effect on the layout today.
- **`null` is `None`, never `Some("")`.** `DockModel` groups windows with `group_key`: `app_id`, else `"class:{wm_class}"`, else `"win:{id}"`. A `wm_class` of `Some("")` would put all such windows in one group `"class:"`.
- **`app_id`.** The Shell's id (`firefox.desktop`) is already in the canonical Linux form kept as is by `normalize_app_id`, so it compares equal to the pinned ids. When the bridge sends `null`, resolve it as the X11 backend does, inside the platform layer: `index.resolve(&WindowHints { wm_class, wm_instance, gtk_application_id, pid })`, where `wm_class`, `wm_instance` and `gtk_application_id` are `Option<&str>` and `pid` is `Option<u32>` (note: the field is `gtk_application_id` in `WindowHints`, `gtk_app_id` in `WindowInfo`). Never in UI code.
- **Equality.** `WindowInfo` derives `PartialEq`, `title` included: a title change yields a different snapshot, which is why the bridge emits `WindowsChanged` on `notify::title`.
- **Which windows exist.** X11 keeps untyped windows and types `NORMAL` / `DIALOG`, minus `_NET_WM_STATE_SKIP_TASKBAR`; the bridge keeps `NORMAL`, `DIALOG` and `MODAL_DIALOG`, minus `skip_taskbar`. The only difference is the explicit `MODAL_DIALOG`.

JSON keys with **no** `WindowInfo` counterpart: `focused` (→ `DesktopSnapshot.active`, §6), `frame` and `scale` (→ `active_geometry`, §6), `app_name`, `wayland`, `monitor` (ignored; `app_name` is redundant with `AppCatalog::label`).

`WindowInfo` derives `Deserialize`, but the bridge JSON cannot be deserialized into it directly: `workspace` and `attention` have other names, and `pid` / `workspace` need the conversions above. Use an intermediate struct (§6).

## 6. Mapping to `DesktopSnapshot`, `BackendEvent` and units

`PxRect`, from `crates/dockcraft-core/src/geometry.rs`:

```rust
/// Rectangle en pixels physiques (coordonnées écran, origine en haut à gauche).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PxRect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}
// PxRect::new(x: i32, y: i32, w: u32, h: u32) is `const`; also right(), bottom(), intersects(&Self), contains(i32, i32).
```

`PxRect` derives `Serialize` / `Deserialize` as a *struct* (`{"x":..,"y":..,"w":..,"h":..}`): it cannot read the bridge's `[x, y, w, h]` array directly. Parse into `[i32; 4]`, then convert (below).

| Rust | Bridge |
|------|--------|
| `DesktopSnapshot.windows` | `ListWindows()` minus the dock's own windows (§5 sketch: same rule as X11, preferences window kept), same order. |
| `DesktopSnapshot.active: Option<WindowId>` | `id` of the entry with `focused == true`, else `None`. |
| `DesktopSnapshot.active_geometry: Option<PxRect>` | `frame` of that entry multiplied by its `scale` and converted to `PxRect`; `None` if there is no active window or it is minimized (the X11 backend applies the same rule). |
| `DesktopSnapshot.background_apps` | Not provided → empty `Vec`. The X11 backend builds it from the X11 window tree (`tray_apps`), which does not see Wayland-native clients. |
| `BackendEvent::Snapshot(_)` | On `WindowsChanged`: call `ListWindows`, build the snapshot, **send only if it differs** from the previous one (backend contract). The bridge already coalesces to 25 ms, matching the contract. |
| `BackendEvent::ActiveGeometry(Option<PxRect>)` | On `ActiveGeometryChanged(rect)`: parse `rect` as JSON — an object `{frame, scale}` → `Some`, `"null"` → `None` — then convert with that payload's own `scale`. |
| `BackendEvent::ScreenChanged` | No dedicated event. After a monitor layout or scale change the bridge emits `ActiveGeometryChanged` and `WindowsChanged`; the client may treat a changed `scale` as a screen change. |

Conversion sketch (illustrative, not compiled; `WindowInfo`, `WindowId` from `dockcraft_core::model`, `PxRect` from `dockcraft_core::geometry`):

```rust
#[derive(serde::Deserialize)]
struct BridgeWindow {
    id: u64,
    title: String,
    app_id: Option<String>,
    wm_class: Option<String>,
    wm_instance: Option<String>,
    gtk_app_id: Option<String>,
    pid: u32,
    minimized: bool,
    focused: bool,
    attention: bool,
    workspace: i32,
    frame: [i32; 4],               // [x, y, w, h], logical pixels
    scale: f64,                    // API 2: scale factor of the window's monitor
    // app_name, wayland, monitor: ignored (serde skips unknown fields by default)
}

/// Payload of `ActiveGeometryChanged` (API 2); the string "null" deserializes to `Option::None`.
#[derive(serde::Deserialize)]
struct ActiveGeometryPayload {
    frame: [i32; 4],
    scale: f64,
}

impl BridgeWindow {
    fn to_window_info(&self) -> WindowInfo {
        WindowInfo {
            id: WindowId(self.id),
            title: self.title.clone(),
            wm_instance: self.wm_instance.clone(),
            wm_class: self.wm_class.clone(),
            gtk_app_id: self.gtk_app_id.clone(),
            pid: (self.pid != 0).then_some(self.pid),
            app_id: self.app_id.clone(),   // None → the platform layer resolves it with WindowHints, as the X11 backend does
            // Same convention as X11 (raw _NET_WM_DESKTOP): all workspaces (-1) → Some(0xFFFF_FFFF).
            desktop: Some(u32::try_from(self.workspace).unwrap_or(u32::MAX)),
            minimized: self.minimized,
            demands_attention: self.attention,
        }
    }
}

/// Logical → physical pixels with the `scale` of the JSON (`BridgeWindow.scale` or `ActiveGeometryPayload.scale`).
/// Exact when the whole virtual screen shares one scale (see *Units*).
/// The edges are scaled, not the width and height, so neighbouring rectangles still touch exactly.
fn frame_to_px(frame: [i32; 4], scale: f64) -> PxRect {
    let [x, y, w, h] = frame;
    let px = |v: i32| (f64::from(v) * scale).round() as i32;
    let (left, top) = (px(x), px(y));
    let (right, bottom) = (px(x + w), px(y + h));
    PxRect::new(left, top, (right - left).max(0) as u32, (bottom - top).max(0) as u32)
}
// frame_to_px([0, 32, 1920, 1048], 1.0)  == PxRect::new(0, 32, 1920, 1048)
// frame_to_px([0, 32, 960, 524], 2.0)    == PxRect::new(0, 64, 1920, 1048)
// frame_to_px([10, 10, 101, 101], 1.25)  == PxRect::new(13, 13, 126, 126)   // edges 12.5→13 and 138.75→139

/// Same rule as the X11 backend (`read_window`): ignore DockCraft's own windows, except the preferences window.
fn is_own_window_to_hide(w: &WindowInfo) -> bool {
    w.pid == Some(std::process::id())
        && !(w.wm_instance.as_deref() == Some("dockcraft-prefs")
            || w.wm_class.as_deref() == Some("dockcraft-prefs")
            || w.title.contains("Réglages du Dock")
            || w.title.contains("Dock Settings"))
}
// snapshot.windows = bridge_windows.iter().map(BridgeWindow::to_window_info).filter(|w| !is_own_window_to_hide(w)).collect();

// Event path: `rect_arg` is the string argument of ActiveGeometryChanged.
let payload: Option<ActiveGeometryPayload> = serde_json::from_str(rect_arg)?;   // "null" → None
let active_geometry: Option<PxRect> = payload.map(|p| frame_to_px(p.frame, p.scale));

// Snapshot path: the focused, non-minimized entry of ListWindows.
let active_geometry: Option<PxRect> = bridge_windows
    .iter()
    .find(|w| w.focused && !w.minimized)
    .map(|w| frame_to_px(w.frame, w.scale));
```

**Units.** The backend contract says *physical pixels, absolute* (and `PxRect` is documented as physical pixels). Mutter's `get_frame_rect()` returns **logical** pixels, so the client must convert before building a `PxRect`, or the `IntelligentDodge` test against the dock rectangle will be off. With a scale of 1 the values are equal.

- **Where the scale comes from (API 2).** Every `ListWindows` entry and every `ActiveGeometryChanged` payload carries the `scale` of the window's monitor (`global.display.get_monitor_scale`), so no other source is needed (`MonitorInfo { name, rect, primary }` in `ABSTRACTION_LAYER.md` has no scale field). It is refreshed after `monitors-changed`, so a scale change does not leave a stale geometry.
- **One scale only.** `frame_to_px` is exact when every monitor has the same scale. With mixed scales, the logical virtual screen is not a uniform scaling of the physical one: convert per monitor, `physical = monitor_physical_origin + (logical − monitor_logical_origin) × scale`, using the window's `monitor`. The bridge gives the scale but not the monitors' origins, which must come from the client's own screen information.

**Consistency.** On a focus change the bridge emits `ActiveGeometryChanged` immediately and `WindowsChanged` ≤ 25 ms later, so the geometry may briefly refer to a window that `snapshot.active` does not name yet. Treat the next snapshot as authoritative.

## 7. Mapping to `DesktopBackend` methods

| Trait method | With the bridge |
|--------------|-----------------|
| `snapshot()` | `ListWindows` → §6. |
| `start_event_stream(tx, wake)` | Subscribe to `WindowsChanged` and `ActiveGeometryChanged` (payload §3); push `BackendEvent`s, then call `wake()`. Re-subscribe / resend a full `Snapshot` when `org.dockcraft.Shell` reappears. |
| `activate_window(id)` | `Activate(id.0)`. |
| `minimize_window(id)` | `Minimize(id.0)`. |
| `close_window(id)` | `Close(id.0)`. |
| `window_icon(id, size)` | Not provided: `Ok(None)`, or resolve through the catalog icon of `app_id` (`icons::resolve_icon`). |
| `window_thumbnail(..)` | Not provided: default `Ok(None)`. |
| `set_window_icon_geometry(..)` | Not provided: default `Ok(())`. |
| `any_pointer_button_down()` | Not provided: `false`. |
| `screen_info`, `setup_dock_window`, `place_window`, `window_geometry`, `reserve_space`, `set_input_region` | Out of scope of the bridge: docking and monitor geometry must come from elsewhere (for example X11 / XWayland); the bridge only gives the `scale` of a window's monitor. |

`capabilities()` for a window-list-only provider would be `window_list: true`, `minimize: true`, and `struts` / `input_region` / `positioning` taken from whatever backend handles docking.

## 8. Limits of API version 2

- No change notification for a window's `wm_class` or `gtk_app_id` (a late-set class can leave `app_id` unresolved until the next event).
- The `monitor` and `scale` of a **non-focused** window change silently when it moves to another monitor; they are up to date at the next `ListWindows`. The focused window's scale follows its geometry signals, and every entry is refreshed after `monitors-changed`.
- `scale` is that of the window's own monitor (`get_monitor()`, the one holding most of the window): a window straddling two monitors with different scales is converted with a single factor.
- The bridge sends no monitor geometry; converting coordinates across monitors of different scales needs the monitors' origins from elsewhere (§6, *Units*).
- Window actions report neither success nor failure.
- `ActiveGeometryChanged` is not rate-limited; a client that only needs smart hiding may throttle it.
- Any process of the user's session can call `Activate` / `Minimize` / `Close` (session bus, same user); there is no further access control.
