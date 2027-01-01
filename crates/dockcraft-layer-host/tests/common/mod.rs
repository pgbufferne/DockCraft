//! Aides communes aux tests d'intégration (sway headless) : pointeur virtuel, capture `grim`, processus enfants.
#![allow(dead_code)]
use std::process::{Child, Command};

use smithay_client_toolkit::reexports::{
    client::{
        Connection, Dispatch, QueueHandle,
        globals::{GlobalListContents, registry_queue_init},
        protocol::{wl_pointer, wl_registry},
    },
    protocols_wlr::virtual_pointer::v1::client::{zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1},
};

/// Pointeur virtuel (wlroots) : donne un `wl_pointer` au seat d'un sway headless, qui n'a aucun périphérique.
pub struct Vp {
    conn: Connection,
    ptr: ZwlrVirtualPointerV1,
    ext: (u32, u32),
    t: u32,
}
struct VpState;
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for VpState {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ZwlrVirtualPointerManagerV1, ()> for VpState {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerManagerV1,
        _: <ZwlrVirtualPointerManagerV1 as smithay_client_toolkit::reexports::client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ZwlrVirtualPointerV1, ()> for VpState {
    fn event(_: &mut Self, _: &ZwlrVirtualPointerV1, _: <ZwlrVirtualPointerV1 as smithay_client_toolkit::reexports::client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Vp {
    pub fn new(ext: (u32, u32)) -> Self {
        Self::on(Connection::connect_to_env().expect("connexion pointeur virtuel"), ext)
    }
    /// Pointeur virtuel sur une connexion donnée (compositeur lancé par le test lui-même).
    pub fn on(conn: Connection, ext: (u32, u32)) -> Self {
        let (globals, mut q) = registry_queue_init::<VpState>(&conn).unwrap();
        let qh = q.handle();
        let mgr = globals.bind::<ZwlrVirtualPointerManagerV1, _, _>(&qh, 1..=2, ()).expect("zwlr_virtual_pointer_manager_v1");
        let ptr = mgr.create_virtual_pointer(None, &qh, ());
        q.roundtrip(&mut VpState).unwrap();
        Self { conn, ptr, ext, t: 1 }
    }
    fn tick(&mut self) -> u32 {
        self.t += 10;
        self.t
    }
    pub fn move_to(&mut self, x: i32, y: i32) {
        let t = self.tick();
        self.ptr.motion_absolute(t, x as u32, y as u32, self.ext.0, self.ext.1);
        self.ptr.frame();
        self.conn.flush().unwrap();
    }
    pub fn button(&mut self, pressed: bool) {
        let t = self.tick();
        let st = if pressed { wl_pointer::ButtonState::Pressed } else { wl_pointer::ButtonState::Released };
        self.ptr.button(t, 0x110, st);
        self.ptr.frame();
        self.conn.flush().unwrap();
    }
    pub fn right_click(&mut self) {
        for st in [wl_pointer::ButtonState::Pressed, wl_pointer::ButtonState::Released] {
            let t = self.tick();
            self.ptr.button(t, 0x111, st);
            self.ptr.frame();
        }
        self.conn.flush().unwrap();
    }
    pub fn scroll_down(&mut self, v: f64) {
        let t = self.tick();
        self.ptr.axis(t, wl_pointer::Axis::VerticalScroll, v);
        self.ptr.frame();
        self.conn.flush().unwrap();
    }
}

pub struct Kill(pub Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub mod dnd_source;

pub const RED: [u8; 3] = [200, 30, 30];

/// Capture plein écran en PPM (P6) → (largeur, hauteur, pixels RGB).
pub fn screenshot() -> (usize, usize, Vec<u8>) {
    let out = Command::new("grim").args(["-t", "ppm", "-"]).output().expect("grim");
    assert!(out.status.success(), "grim a échoué : {}", String::from_utf8_lossy(&out.stderr));
    let d = out.stdout;
    let mut pos = 0;
    let mut tok = || {
        while d[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let s = pos;
        while !d[pos].is_ascii_whitespace() {
            pos += 1;
        }
        String::from_utf8_lossy(&d[s..pos]).to_string()
    };
    assert_eq!(tok(), "P6");
    let (w, h): (usize, usize) = (tok().parse().unwrap(), tok().parse().unwrap());
    let _max = tok();
    pos += 1;
    (w, h, d[pos..].to_vec())
}

pub fn px(img: &(usize, usize, Vec<u8>), x: i32, y: i32) -> [u8; 3] {
    let i = (y as usize * img.0 + x as usize) * 3;
    [img.2[i], img.2[i + 1], img.2[i + 2]]
}

pub fn near(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(&b).all(|(x, y)| x.abs_diff(*y) <= 6)
}
