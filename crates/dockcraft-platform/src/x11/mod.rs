//! Backend X11 (Xorg, Cinnamon/Muffin, et tout gestionnaire respectant EWMH) via `x11rb` (Rust pur).
//!
//! * `ewmh.rs`    : propriétés du Dock (type, état, struts, forme d'entrée) et commandes de fenêtres ;
//! * `windows.rs` : lecture de `_NET_CLIENT_LIST`, noms, classes, états, icônes ;
//! * `events.rs`  : thread d'événements `PropertyNotify` sur la racine et les clients.

mod atoms;
mod events;
mod ewmh;
mod windows;

use std::sync::{Arc, mpsc::Sender};

use dockcraft_core::{DockPosition, PxRect, WindowId};
use x11rb::{
    connection::Connection,
    errors::{ConnectError, ConnectionError, ReplyError, ReplyOrIdError},
    protocol::{randr::ConnectionExt as _, xproto::ConnectionExt as _},
    rust_connection::RustConnection,
};

use crate::{backend::*, desktop_entry::DesktopIndex};
use atoms::Atoms;

macro_rules! from_x11_error {
    ($($t:ty => $variant:ident),+ $(,)?) => {$(
        impl From<$t> for BackendError {
            fn from(e: $t) -> Self { BackendError::$variant(e.to_string()) }
        }
    )+};
}
from_x11_error!(ConnectError => Connection, ConnectionError => Protocol, ReplyError => Protocol, ReplyOrIdError => Protocol);

/// État partagé entre l'UI, les workers d'icônes et le thread d'événements.
/// `RustConnection` est `Send + Sync` : les requêtes de plusieurs threads s'entrelacent proprement.
pub(crate) struct Inner {
    pub conn: RustConnection,
    pub screen_num: usize,
    pub root: u32,
    pub atoms: Atoms,
    pub index: Arc<DesktopIndex>,
}

pub struct X11Backend {
    inner: Arc<Inner>,
}

impl X11Backend {
    pub fn connect(index: Arc<DesktopIndex>) -> Result<Self> {
        let (conn, screen_num) = RustConnection::connect(None)?;
        let root = conn.setup().roots[screen_num].root;
        let atoms = Atoms::new(&conn)?.reply()?;
        Ok(Self { inner: Arc::new(Inner { conn, screen_num, root, atoms, index }) })
    }
}

impl DesktopBackend for X11Backend {
    fn name(&self) -> &'static str {
        "x11"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities { struts: true, input_region: true, window_list: true, minimize: true, positioning: true }
    }

    fn screen_info(&self) -> Result<ScreenInfo> {
        let i = &*self.inner;
        let screen = &i.conn.setup().roots[i.screen_num];
        let size = (u32::from(screen.width_in_pixels), u32::from(screen.height_in_pixels));
        let mut monitors = Vec::new();
        // RandR 1.5 : liste des moniteurs logiques ; absent sur de très vieux serveurs.
        if let Ok(reply) = i.conn.randr_get_monitors(i.root, true).map_err(BackendError::from).and_then(|c| c.reply().map_err(Into::into)) {
            for m in reply.monitors {
                let name = i.conn.get_atom_name(m.name).ok().and_then(|c| c.reply().ok()).map(|r| String::from_utf8_lossy(&r.name).into_owned()).unwrap_or_default();
                monitors.push(MonitorInfo { name, rect: PxRect::new(i32::from(m.x), i32::from(m.y), u32::from(m.width), u32::from(m.height)), primary: m.primary });
            }
        }
        if monitors.is_empty() {
            monitors.push(MonitorInfo { name: "root".into(), rect: PxRect::new(0, 0, size.0, size.1), primary: true });
        }
        Ok(ScreenInfo { size, monitors })
    }

    fn setup_dock_window(&self, window: NativeWindowId, _edge: DockPosition) -> Result<()> {
        self.inner.setup_dock_window(window as u32)
    }
    fn window_geometry(&self, window: NativeWindowId) -> Result<PxRect> {
        self.inner.window_geometry(window as u32)
    }
    fn place_window(&self, window: NativeWindowId, rect: PxRect) -> Result<()> {
        self.inner.place_window(window as u32, rect)
    }
    fn reserve_space(&self, window: NativeWindowId, strut: Option<StrutReservation>) -> Result<()> {
        self.inner.reserve_space(window as u32, strut)
    }
    fn set_input_region(&self, window: NativeWindowId, region: Option<&[PxRect]>) -> Result<()> {
        self.inner.set_input_region(window as u32, region)
    }

    fn snapshot(&self) -> Result<DesktopSnapshot> {
        self.inner.snapshot()
    }
    fn start_event_stream(&self, tx: Sender<BackendEvent>, wake: WakeFn) -> Result<()> {
        events::spawn(Arc::clone(&self.inner), tx, wake)
    }

    fn activate_window(&self, id: WindowId) -> Result<()> {
        self.inner.activate(id.0 as u32)
    }
    fn minimize_window(&self, id: WindowId) -> Result<()> {
        self.inner.minimize(id.0 as u32)
    }
    fn close_window(&self, id: WindowId) -> Result<()> {
        self.inner.close(id.0 as u32)
    }
    fn stacking_order(&self) -> Result<Vec<WindowId>> {
        self.inner.stacking_order()
    }
    fn restore_stacking(&self, order: &[WindowId]) -> Result<()> {
        self.inner.restore_stacking(order)
    }
    fn window_icon(&self, id: WindowId, min_size: u32) -> Result<Option<IconImage>> {
        self.inner.window_icon(id.0 as u32, min_size)
    }

    fn window_thumbnail(&self, id: WindowId, max_w: u32, max_h: u32) -> Result<Option<IconImage>> {
        use x11rb::protocol::xproto::{GetImageReply, ImageFormat};
        let win = id.0 as u32;
        let Ok(geom_c) = self.inner.conn.get_geometry(win) else { return Ok(None) };
        let Ok(geom) = geom_c.reply() else { return Ok(None) };
        if geom.width == 0 || geom.height == 0 || geom.depth < 24 {
            return Ok(None);
        }
        let Ok(img_c) = self.inner.conn.get_image(ImageFormat::Z_PIXMAP, win, 0, 0, geom.width, geom.height, !0) else {
            return Ok(None);
        };
        let Ok(GetImageReply { data, .. }) = img_c.reply() else { return Ok(None) };
        let sw = geom.width as usize;
        let sh = geom.height as usize;
        if data.len() < sw * sh * 4 {
            return Ok(None);
        }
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
                // X11 ZPixmap 24/32-bit est en BGRX
                rgba[di] = data[si + 2];
                rgba[di + 1] = data[si + 1];
                rgba[di + 2] = data[si];
                rgba[di + 3] = 255;
            }
        }
        Ok(Some(IconImage { width: dw as u32, height: dh as u32, rgba_premultiplied: rgba }))
    }

    fn any_pointer_button_down(&self) -> bool {
        use x11rb::protocol::xproto::KeyButMask;
        let Ok(cookie) = self.inner.conn.query_pointer(self.inner.root) else {
            return false;
        };
        let Ok(reply) = cookie.reply() else {
            return false;
        };
        let buttons = KeyButMask::BUTTON1 | KeyButMask::BUTTON2 | KeyButMask::BUTTON3 | KeyButMask::BUTTON4 | KeyButMask::BUTTON5;
        reply.mask.intersects(buttons)
    }
}
