//! Surfaces secondaires du dock, toutes sur la connexion du backend (comme la surface principale) :
//! * **popup** : `xdg_popup` fils de la layer-surface du dock (`zwlr_layer_surface_v1.get_popup`) ;
//! * **overlay** : layer-surface `overlay`, 4 bords, clavier exclusif (lanceur) ;
//! * **fenêtre** : `xdg_toplevel` classique (préférences).
//!
//! Chaque surface reçoit ses propres événements ([`HostEvent`]) dans le canal fourni à l'ouverture. Ordre de fermeture :
//! l'hôte détruit **d'abord** sa surface GPU (wgpu), puis appelle [`close_surface`].

use super::compat::{Result, err_connection, err_protocol, err_unsupported};
use super::shared::{HostCursor, HostEvent, HostKeyboard, HostSink, Inner, Role, Secondary};
use super::{WaylandHostHandles, keyboard_interactivity};
use crate::backend::WakeFn;
use smithay_client_toolkit::reexports::client::Proxy;
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_positioner::{Anchor as PosAnchor, ConstraintAdjustment, Gravity};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{Anchor, Layer};
use smithay_client_toolkit::shell::xdg::XdgPositioner;
use smithay_client_toolkit::shell::xdg::popup::Popup;
use smithay_client_toolkit::shell::xdg::window::WindowDecorations;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::mpsc::Sender;

/// Rectangle d'ancrage et taille d'un popup, en **pixels logiques locaux à la surface de son parent** (le dock, ou le
/// popup parent d'une cascade ; origine = coin haut-gauche de ce parent, qui contient forcément le rectangle).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PopupSpec {
    /// `(x, y, largeur, hauteur)` de l'élément qui ouvre le popup (ex. une icône).
    pub anchor_rect: (i32, i32, u32, u32),
    /// Taille demandée du popup.
    pub size: (u32, u32),
    /// `true` : `xdg_popup.grab` — un clic hors du popup le ferme (`popup_done`). Exige un clic préalable sur le dock
    /// (numéro de série de l'événement). `false` : le popup reste jusqu'à `close_surface`.
    pub grab: bool,
    /// Popup qui porte celui-ci (cascade des sous-menus) : doit être le plus récent encore ouvert. `None` : le dock.
    /// Avec un parent, `anchor_rect` est exprimé dans le repère de ce popup (sa géométrie), pas du dock.
    pub parent: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToplevelSpec {
    pub title: String,
    pub app_id: String,
    /// Taille initiale ; le compositeur peut en imposer une autre (tuilage…).
    pub size: (u32, u32),
}

fn current() -> Result<Arc<Inner>> {
    super::current_inner().ok_or_else(|| err_connection("backend Wayland non initialisé (appeler connect d'abord)"))
}

fn handles(inner: &Inner, surface: &WlSurface) -> Result<WaylandHostHandles> {
    let surf = NonNull::new(surface.id().as_ptr() as *mut c_void).ok_or_else(|| err_protocol("wl_surface sans pointeur natif"))?;
    let display = NonNull::new(inner.conn.backend().display_ptr() as *mut c_void).ok_or_else(|| err_connection("wl_display sans pointeur natif"))?;
    Ok(WaylandHostHandles { display, surface: surf })
}

fn scale_objects(inner: &Inner, surface: &WlSurface) -> (Option<super::shared::FracObj>, Option<super::shared::Viewport>) {
    match (&inner.frac_manager, &inner.viewporter) {
        (Some(fm), Some(vp)) => (Some(fm.get_fractional_scale(surface, &inner.qh, super::state::Marker)), Some(vp.get_viewport(surface, &inner.qh, super::state::Marker))),
        _ => (None, None),
    }
}

fn register(g: &mut super::shared::Shared, inner: &Inner, surface: WlSurface, role: Role, tx: Sender<HostEvent>, wake: WakeFn, requested: (i32, i32)) {
    let (frac_obj, viewport) = scale_objects(inner, &surface);
    g.secondary.push(Secondary {
        key: surface.id().as_ptr() as usize as u64,
        surface,
        role,
        sink: HostSink { tx, wake },
        requested,
        configured: None,
        scale: 1.0,
        fractional: false,
        viewport,
        frac_obj,
    });
}

/// Ouvre un popup ancré à un rectangle de la barre (ou au sommet de la pile de popups en cascade).
pub fn open_popup(spec: PopupSpec, tx: Sender<HostEvent>, wake: WakeFn) -> Result<WaylandHostHandles> {
    let inner = current()?;
    let xdg = inner.xdg_shell.as_ref().ok_or_else(|| err_unsupported("xdg-shell"))?;
    let mut g = inner.lock();

    if spec.parent.is_none() {
        // Détruire immédiatement toute popup déjà ouverte (ex. infobulle au survol)
        // avant d'en créer une nouvelle rattachée au dock.
        let mut old_popups = Vec::new();
        let mut i = 0;
        while i < g.secondary.len() {
            if matches!(g.secondary[i].role, Role::Popup(_)) {
                let old = g.secondary.remove(i);
                g.cursors.remove(&old.key);
                if g.pointer_on == Some(old.key) {
                    g.pointer_on = None;
                }
                if g.kb_focus == Some(old.key) {
                    g.kb_focus = None;
                }
                old_popups.push(old);
            } else {
                i += 1;
            }
        }
        for old in old_popups {
            let _ = old.sink.tx.send(HostEvent::Closed);
            (old.sink.wake)();
            old.destroy();
        }
    }

    let topmost = g.secondary.iter().rev().find(|s| matches!(s.role, Role::Popup(_))).map(|s| s.key);
    if spec.parent != topmost {
        return Err(err_protocol("un popup se pose sur le popup le plus récent encore ouvert, ou sur le dock s'il n'y en a pas"));
    }
    let parent_xdg = match spec.parent {
        Some(key) => match g.secondary.iter().find(|s| s.key == key).map(|s| &s.role) {
            Some(Role::Popup(parent)) => Some(parent.xdg_surface().clone()),
            _ => return Err(err_protocol("popup parent inconnu")),
        },
        None => None,
    };

    let dock = g.dock.as_ref().ok_or_else(|| err_protocol("surface du dock absente : appeler host_handles d'abord"))?;
    let seat = g.seat.clone();
    let serial = g.last_press_serial;
    if spec.grab && (serial == 0 || seat.is_none()) {
        return Err(err_protocol("popup avec grab : exige un clic préalable sur le dock (numéro de série d'événement)"));
    }

    let positioner = XdgPositioner::new(xdg).map_err(err_protocol)?;
    let (ax, ay, aw, ah) = spec.anchor_rect;
    positioner.set_size(spec.size.0.max(1) as i32, spec.size.1.max(1) as i32);
    positioner.set_anchor_rect(ax, ay, aw.max(1) as i32, ah.max(1) as i32);
    if spec.parent.is_some() {
        // Cascade : le sous-menu s'ouvre à droite de son parent (ancre = bord droit du rectangle), et se retourne à gauche
        // s'il sort de l'écran.
        positioner.set_anchor(PosAnchor::TopRight);
        positioner.set_gravity(Gravity::BottomRight);
        positioner.set_constraint_adjustment(ConstraintAdjustment::SlideY | ConstraintAdjustment::FlipX);
    } else {
        let (anchor, gravity) = match dock.edge {
            super::layout::Edge::Bottom => (PosAnchor::Top, Gravity::Top),
            super::layout::Edge::Top => (PosAnchor::Bottom, Gravity::Bottom),
            super::layout::Edge::Left => (PosAnchor::Right, Gravity::Right),
            super::layout::Edge::Right => (PosAnchor::Left, Gravity::Left),
        };
        positioner.set_anchor(anchor);
        positioner.set_gravity(gravity);
        positioner.set_constraint_adjustment(ConstraintAdjustment::SlideX | ConstraintAdjustment::SlideY | ConstraintAdjustment::FlipX | ConstraintAdjustment::FlipY);
    }

    let surface = inner.compositor.create_surface(&inner.qh);
    let popup = Popup::from_surface(parent_xdg.as_ref(), &positioner, &inner.qh, surface.clone(), xdg).map_err(err_protocol)?;
    if parent_xdg.is_none() {
        dock.layer.get_popup(popup.xdg_popup()); // parent = layer-surface du dock (avant le 1er commit)
    }
    if let (true, Some(seat)) = (spec.grab, seat.as_ref()) {
        popup.xdg_popup().grab(seat, serial);
    }
    popup.wl_surface().commit();
    let h = handles(&inner, &surface)?;
    register(&mut g, &inner, surface, Role::Popup(popup), tx, wake, (spec.size.0 as i32, spec.size.1 as i32));
    drop(g);
    let _ = inner.conn.flush();
    Ok(h)
}

/// Ouvre l'overlay du lanceur : layer-surface `overlay`, `exclusive_zone = -1` (ignore les zones exclusives des barres) et
/// clavier **exclusif** : les touches, `Échap` compris, arrivent à l'hôte (`HostEvent::Key`). Fermer = [`close_surface`]
/// (la surface est détruite, le focus clavier est rendu).
/// `size` : taille logique d'un panneau **centré** sur la sortie (sans ancre) ; `None` : plein écran, ancré aux 4 bords.
pub fn open_overlay(output: Option<&str>, size: Option<(u32, u32)>, tx: Sender<HostEvent>, wake: WakeFn) -> Result<WaylandHostHandles> {
    let inner = current()?;
    let shell = inner.layer_shell.as_ref().ok_or_else(|| err_unsupported("wlr-layer-shell"))?;
    let mut g = inner.lock();
    let out = output.and_then(|n| g.outputs.iter().find(|o| o.name == n)).or_else(|| g.dock_output());
    let (out_wl, requested) = (out.map(|o| o.wl.clone()), out.map_or((1, 1), |o| (o.logical.w.max(1), o.logical.h.max(1))));
    let requested = size.map_or(requested, |(w, h)| (w.max(1) as i32, h.max(1) as i32));
    let surface = inner.compositor.create_surface(&inner.qh);
    let layer = shell.create_layer_surface(&inner.qh, surface.clone(), Layer::Overlay, Some("dockcraft-launcher"), out_wl.as_ref());
    match size {
        Some((w, h)) => {
            layer.set_anchor(Anchor::empty()); // sans ancre : centrée par le compositeur
            layer.set_size(w.max(1), h.max(1));
        }
        None => {
            layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
            layer.set_size(0, 0); // 0 = la taille de la sortie
        }
    }
    layer.set_exclusive_zone(-1);
    layer.set_keyboard_interactivity(keyboard_interactivity(HostKeyboard::Exclusive));
    layer.commit();
    let h = handles(&inner, &surface)?;
    register(&mut g, &inner, surface, Role::Overlay(layer), tx, wake, requested);
    drop(g);
    let _ = inner.conn.flush();
    Ok(h)
}

/// Ouvre une fenêtre `xdg_toplevel` (préférences) avec décorations serveur si le compositeur les propose.
/// `app_id` doit commencer par `dockcraft` pour être exclue des snapshots de fenêtres.
pub fn open_toplevel(spec: &ToplevelSpec, tx: Sender<HostEvent>, wake: WakeFn) -> Result<WaylandHostHandles> {
    let inner = current()?;
    let xdg = inner.xdg_shell.as_ref().ok_or_else(|| err_unsupported("xdg-shell"))?;
    let mut g = inner.lock();
    let surface = inner.compositor.create_surface(&inner.qh);
    let window = xdg.create_window(surface.clone(), WindowDecorations::ServerDefault, &inner.qh);
    window.set_title(spec.title.clone());
    window.set_app_id(spec.app_id.clone());
    window.set_min_size(Some((160, 120)));
    window.commit();
    let h = handles(&inner, &surface)?;
    register(&mut g, &inner, surface, Role::Toplevel(window), tx, wake, (spec.size.0.max(1) as i32, spec.size.1.max(1) as i32));
    drop(g);
    let _ = inner.conn.flush();
    Ok(h)
}

/// Détruit une surface secondaire (rôle + `wl_surface`). **L'hôte doit avoir détruit sa surface GPU avant** (une
/// swapchain ne doit pas survivre à sa `wl_surface`). Sans effet si `key` est inconnue.
pub fn close_surface(key: u64) {
    let Some(inner) = super::current_inner() else { return };
    let sec = {
        let mut g = inner.lock();
        g.cursors.remove(&key);
        if g.pointer_on == Some(key) {
            g.pointer_on = None;
        }
        if g.kb_focus == Some(key) {
            g.kb_focus = None;
        }
        g.secondary.iter().position(|s| s.key == key).map(|i| g.secondary.remove(i))
    };
    if let Some(s) = sec {
        s.destroy();
    }
    let _ = inner.conn.flush();
}

/// Curseur voulu pour la surface `key` (dock ou secondaire) ; appliqué quand le pointeur est dessus.
pub fn set_surface_cursor(key: u64, cursor: HostCursor) {
    let Some(inner) = super::current_inner() else { return };
    let mut g = inner.lock();
    if g.cursors.get(&key) == Some(&cursor) {
        return;
    }
    g.cursors.insert(key, cursor);
    if g.pointer_on == Some(key) {
        g.apply_cursor(&inner.conn);
    }
    drop(g);
    let _ = inner.conn.flush();
}

/// Rectangle **absolu** (logique, repère des sorties) de la surface du dock : l'hôte en déduit où poser les popups ancrés
/// dessus. D'après la taille confirmée (sinon demandée) et la géométrie théorique d'une layer-surface ancrée sur un bord ;
/// `None` tant que le dock ou sa sortie sont inconnus.
pub fn dock_rect() -> Option<(i32, i32, u32, u32)> {
    let inner = super::current_inner()?;
    let g = inner.lock();
    let dock = g.dock.as_ref()?;
    let output = g.dock_output()?.logical;
    let size = dock.configured.unwrap_or(dock.requested);
    let r = super::layout::surface_rect(output, dock.edge, dock.margin, size);
    Some((r.x, r.y, r.w.max(0) as u32, r.h.max(0) as u32))
}