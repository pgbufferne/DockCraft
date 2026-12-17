//! Intégration EWMH : ce qui fait d'une fenêtre un vrai « dock » pour Muffin, Openbox, KWin (X11)…

use dockcraft_core::PxRect;
use x11rb::{
    connection::Connection,
    protocol::{
        shape::{self, ConnectionExt as _},
        xproto::{AtomEnum, ClientMessageEvent, ClipOrdering, ConfigureWindowAux, ConnectionExt as _, EventMask, PropMode, Rectangle, Window},
    },
    wrapper::ConnectionExt as _, // change_property32
};

use super::Inner;
use crate::backend::{Result, StrutReservation};

/// Valeurs de `_NET_WM_STATE` (action) et de l'indication de source.
const STATE_ADD: u32 = 1;
const SOURCE_APPLICATION: u32 = 1;
const SOURCE_PAGER: u32 = 2; // « barre des tâches / pager » : les WM ne limitent pas le vol de focus
const ICONIC_STATE: u32 = 3;
const ALL_DESKTOPS: u32 = 0xFFFF_FFFF;

impl Inner {
    /// Envoie un message client à la racine, destiné au gestionnaire de fenêtres (cf. EWMH §« Root Window Properties »).
    fn send_to_wm(&self, window: Window, message_type: u32, data: [u32; 5]) -> Result<()> {
        let event = ClientMessageEvent::new(32, window, message_type, data);
        self.conn.send_event(false, self.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, event)?;
        self.conn.flush()?;
        Ok(())
    }

    /// 1. `_NET_WM_WINDOW_TYPE = DOCK` ; 2. `_NET_WM_STATE = STICKY + ABOVE (+ SKIP_TASKBAR, SKIP_PAGER)` ;
    /// 3. `_NET_WM_DESKTOP = 0xFFFFFFFF` (tous les bureaux virtuels).
    ///
    /// Une fenêtre pas encore mappée lit les *propriétés* ; une fenêtre déjà mappée n'obéit qu'aux
    /// *messages client* `_NET_WM_STATE` — on fait donc les deux, dans cet ordre.
    pub(super) fn setup_dock_window(&self, w: Window) -> Result<()> {
        let a = &self.atoms;
        let states = [a._NET_WM_STATE_STICKY, a._NET_WM_STATE_ABOVE, a._NET_WM_STATE_SKIP_TASKBAR, a._NET_WM_STATE_SKIP_PAGER];

        self.conn.change_property32(PropMode::REPLACE, w, a._NET_WM_WINDOW_TYPE, AtomEnum::ATOM, &[a._NET_WM_WINDOW_TYPE_DOCK])?;
        self.conn.change_property32(PropMode::REPLACE, w, a._NET_WM_STATE, AtomEnum::ATOM, &states)?;
        self.conn.change_property32(PropMode::REPLACE, w, a._NET_WM_DESKTOP, AtomEnum::CARDINAL, &[ALL_DESKTOPS])?;

        // Fenêtre déjà visible : demander l'état au WM (deux propriétés par message au maximum).
        self.send_to_wm(w, a._NET_WM_STATE, [STATE_ADD, states[0], states[1], SOURCE_APPLICATION, 0])?;
        self.send_to_wm(w, a._NET_WM_STATE, [STATE_ADD, states[2], states[3], SOURCE_APPLICATION, 0])?;
        // Même chose pour le bureau : `_NET_WM_DESKTOP` sur une fenêtre mappée se change par message.
        self.send_to_wm(w, a._NET_WM_DESKTOP, [ALL_DESKTOPS, SOURCE_APPLICATION, 0, 0, 0])?;
        Ok(())
    }

    /// Géométrie réelle : `translate_coordinates` donne la position absolue, même si le WM a
    /// reparenté la fenêtre dans un cadre.
    pub(super) fn window_geometry(&self, w: Window) -> Result<PxRect> {
        let g = self.conn.get_geometry(w)?.reply()?;
        let t = self.conn.translate_coordinates(w, self.root, 0, 0)?.reply()?;
        Ok(PxRect::new(i32::from(t.dst_x), i32::from(t.dst_y), u32::from(g.width), u32::from(g.height)))
    }

    pub(super) fn place_window(&self, w: Window, rect: PxRect) -> Result<()> {
        self.conn.configure_window(w, &ConfigureWindowAux::new().x(rect.x).y(rect.y).width(rect.w).height(rect.h))?;
        self.conn.flush()?;
        Ok(())
    }

    /// `_NET_WM_STRUT_PARTIAL` (12 valeurs) + `_NET_WM_STRUT` (4 valeurs, pour les WM anciens).
    /// `None` écrit des zéros : le WM rend alors l'espace aux fenêtres maximisées.
    pub(super) fn reserve_space(&self, w: Window, strut: Option<StrutReservation>) -> Result<()> {
        let s = strut.unwrap_or_default();
        self.conn.change_property32(PropMode::REPLACE, w, self.atoms._NET_WM_STRUT_PARTIAL, AtomEnum::CARDINAL, &s.to_partial())?;
        self.conn.change_property32(PropMode::REPLACE, w, self.atoms._NET_WM_STRUT, AtomEnum::CARDINAL, &s.to_legacy())?;
        self.conn.flush()?;
        Ok(())
    }

    /// Extension SHAPE, région *Input* : les clics hors de ces rectangles traversent la fenêtre
    /// (indispensable : la fenêtre du Dock est plus grande que sa partie visible).
    pub(super) fn set_input_region(&self, w: Window, region: Option<&[PxRect]>) -> Result<()> {
        match region {
            Some(rects) => {
                let rects: Vec<Rectangle> =
                    rects.iter().map(|r| Rectangle { x: r.x as i16, y: r.y as i16, width: r.w.min(u32::from(u16::MAX)) as u16, height: r.h.min(u32::from(u16::MAX)) as u16 }).collect();
                self.conn.shape_rectangles(shape::SO::SET, shape::SK::INPUT, ClipOrdering::UNSORTED, w, 0, 0, &rects)?;
            }
            None => {
                self.conn.shape_mask(shape::SO::SET, shape::SK::INPUT, w, 0, 0, x11rb::NONE)?;
            }
        }
        self.conn.flush()?;
        Ok(())
    }

    /// Bascule d'abord `_NET_CURRENT_DESKTOP` si la fenêtre est sur un autre bureau (requis par
    /// Muffin/Cinnamon), puis envoie `_NET_ACTIVE_WINDOW`.
    pub(super) fn activate(&self, w: Window) -> Result<()> {
        if let Ok(c) = self.conn.get_property(false, w, self.atoms._NET_WM_DESKTOP, AtomEnum::CARDINAL, 0, 1)
            && let Ok(r) = c.reply()
            && let Some(desk) = r.value32().and_then(|mut it| it.next())
            && desk != ALL_DESKTOPS
        {
            self.send_to_wm(self.root, self.atoms._NET_CURRENT_DESKTOP, [desk, 0, 0, 0, 0])?;
        }
        self.send_to_wm(w, self.atoms._NET_ACTIVE_WINDOW, [SOURCE_PAGER, 0, 0, 0, 0])
    }

    /// `WM_CHANGE_STATE` avec `IconicState` (ICCCM §4.1.4).
    pub(super) fn minimize(&self, w: Window) -> Result<()> {
        self.send_to_wm(w, self.atoms.WM_CHANGE_STATE, [ICONIC_STATE, 0, 0, 0, 0])
    }

    /// `_NET_CLOSE_WINDOW` : fermeture « polie » (`WM_DELETE_WINDOW`) menée par le WM.
    pub(super) fn close(&self, w: Window) -> Result<()> {
        self.send_to_wm(w, self.atoms._NET_CLOSE_WINDOW, [0, SOURCE_PAGER, 0, 0, 0])
    }
}
