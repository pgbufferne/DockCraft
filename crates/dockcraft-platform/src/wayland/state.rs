//! État propriétaire de la file d'événements Wayland (thread `dockcraft-wayland`) : handlers sctk
//! (sorties, seat, layer-shell, compositeur) et `Dispatch` de `zwlr_foreign_toplevel_management_v1`.

use super::apply_input_region;
use super::compat;
use super::dnd;
use super::dodge;
use super::layout::{self, Rect};
use super::shared::{self, Fields, HostButton, HostEvent, HostModifiers, Inner, OutputRec, Role, Secondary, Toplevel};
use crate::backend::BackendEvent;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::data_device_manager::DataDeviceManagerState;
use smithay_client_toolkit::data_device_manager::data_device::{DataDevice, DataDeviceHandler};
use smithay_client_toolkit::data_device_manager::data_offer::{DataOfferHandler, DragOffer};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::LoopHandle;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::client::protocol::{wl_data_device::WlDataDevice, wl_data_device_manager::DndAction};
use smithay_client_toolkit::reexports::client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface};
use smithay_client_toolkit::reexports::client::{Connection, Dispatch, Proxy, QueueHandle, event_created_child};
use smithay_client_toolkit::reexports::protocols::wp::{
    fractional_scale::v1::client::{
        wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
        wp_fractional_scale_v1::{self, WpFractionalScaleV1},
    },
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};
use smithay_client_toolkit::reexports::protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::{self as handle_proto, ZwlrForeignToplevelHandleV1};
use smithay_client_toolkit::reexports::protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::{self as manager_proto, ZwlrForeignToplevelManagerV1};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler, ThemeSpec};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{LayerShellHandler, LayerSurface, LayerSurfaceConfigure};
use smithay_client_toolkit::shell::xdg::popup::{Popup, PopupConfigure, PopupHandler};
use smithay_client_toolkit::shell::xdg::window::{Window, WindowConfigure, WindowHandler};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_dispatch2, delegate_registry, registry_handlers};
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

/// Coalescence des rafales d'événements (cf. contrat `start_event_stream`).
const COALESCE: Duration = Duration::from_millis(25);

pub struct State {
    pub inner: Arc<Inner>,
    pub registry: RegistryState,
    pub outputs: OutputState,
    pub seats: SeatState,
    /// Garde le proxy du gestionnaire de fenêtres vivant.
    #[allow(dead_code)]
    pub manager: Option<ZwlrForeignToplevelManagerV1>,
    pub loop_handle: Option<LoopHandle<'static, State>>,
    pub flush_armed: bool,
    pub screen_dirty: bool,
    pub shm: Shm,
    /// `ext-foreign-toplevel-list-v1` (poignées pour la capture des miniatures).
    pub ext_list: smithay_client_toolkit::foreign_toplevel_list::ForeignToplevelList,
    /// `wl_keyboard` brut (sctk ne gère le clavier qu'avec `xkbcommon`, feature désactivée) : modificateurs seulement.
    pub keyboard: Option<wl_keyboard::WlKeyboard>,
    pub mods: HostModifiers,
    pub data_manager: Option<DataDeviceManagerState>,
    pub data_device: Option<DataDevice>,
    /// Glisser-déposer en cours sur l'une de nos surfaces.
    pub dnd: Option<Dnd>,
}

/// Session de glisser-déposer entrante (offre acceptée pour `text/uri-list`).
pub struct Dnd {
    pub key: u64,
    pub offer: DragOffer,
}

/// Clé d'une surface : son pointeur natif (identique au `NativeWindowId` exposé à l'UI).
fn key_of(surface: &wl_surface::WlSurface) -> u64 {
    surface.id().as_ptr() as usize as u64
}

impl State {
    /// Reconstruit `shared.outputs` depuis sctk (noms, rectangle logique, échelle).
    pub fn refresh_outputs(&mut self) {
        self.refresh_outputs_except(None);
    }

    /// `gone` : sortie en cours de destruction, que sctk liste encore pendant `output_destroyed`.
    fn refresh_outputs_except(&mut self, gone: Option<&wl_output::WlOutput>) {
        let mut recs = Vec::new();
        for wl in self.outputs.outputs().filter(|o| Some(o) != gone) {
            let Some(info) = self.outputs.info(&wl) else { continue };
            let scale = info.scale_factor.max(1);
            let scale_f = scale as f32;
            let (lx, ly) = info.logical_position.unwrap_or(info.location);
            let (lw, lh) = info.logical_size.unwrap_or_else(|| info.modes.iter().find(|m| m.current).map(|m| (m.dimensions.0 / scale, m.dimensions.1 / scale)).unwrap_or((0, 0)));
            recs.push(OutputRec { name: info.name.clone().unwrap_or_else(|| format!("output-{}", wl.id().protocol_id())), wl, logical: Rect::new(lx, ly, lw, lh), scale: scale_f });
        }
        let lost = {
            let mut sh = self.inner.lock();
            sh.outputs = recs;
            sh.dock.as_ref().is_some_and(|d| d.lost)
        };
        self.screen_dirty = true;
        self.schedule_flush();
        if lost {
            self.schedule_reopen();
        }
    }

    /// Propose à l'hôte de recréer la surface du dock, après un délai qui laisse arriver le retrait des sorties et
    /// croît si le compositeur retire aussitôt les surfaces recréées.
    fn schedule_reopen(&mut self) {
        let Some(handle) = self.loop_handle.clone() else { return };
        let delay = COALESCE * (1 << self.inner.lock().reopen_attempts.min(6));
        let res = handle.insert_source(Timer::from_duration(delay), |_, _, st: &mut State| {
            let ready = {
                let sh = st.inner.lock();
                sh.dock.as_ref().is_some_and(|d| d.lost) && !sh.outputs.is_empty()
            };
            if ready {
                st.emit_host(HostEvent::Reopen);
            }
            TimeoutAction::Drop
        });
        if res.is_err() {
            tracing::error!("recréation de la surface du dock impossible à planifier");
        }
    }

    pub fn schedule_flush(&mut self) {
        if self.flush_armed {
            return;
        }
        let Some(handle) = self.loop_handle.clone() else { return };
        self.flush_armed = true;
        let res = handle.insert_source(Timer::from_duration(COALESCE), |_, _, st: &mut State| {
            st.flush_armed = false;
            st.flush_events();
            TimeoutAction::Drop
        });
        if res.is_err() {
            self.flush_armed = false;
        }
    }

    /// Envoie `ScreenChanged` / `Snapshot` si nécessaire, puis réveille l'UI.
    fn flush_events(&mut self) {
        let mut sh = self.inner.lock();
        dodge::sync(&mut sh, &self.inner);
        let _ = self.inner.conn.flush();
        let Some(stream) = sh.stream.clone() else { return };
        let mut sent = false;
        let mut dead = false;

        if std::mem::take(&mut self.screen_dirty) {
            dead |= stream.tx.send(BackendEvent::ScreenChanged).is_err();
            sent = true;
        }
        let snap = shared::snapshot_of(&sh, &self.inner.index);
        if sh.last_sent.as_ref() != Some(&snap) {
            dead |= stream.tx.send(BackendEvent::Snapshot(snap.clone())).is_err();
            sh.last_sent = Some(snap);
            sent = true;
        }
        if dead {
            sh.stream = None; // récepteur disparu
        }
        drop(sh);
        if sent && !dead {
            (stream.wake)();
        }
    }

    /// Envoie un événement à l'hôte de rendu (s'il est abonné) et le réveille.
    fn emit_host(&self, ev: HostEvent) {
        let sink = self.inner.lock().host.clone();
        if let Some(sink) = sink
            && sink.tx.send(ev).is_ok()
        {
            (sink.wake)();
        }
    }

    /// Envoie un événement à la surface `key` (dock ou secondaire) et réveille l'hôte.
    fn emit_to(&self, key: u64, ev: HostEvent) {
        let sink = self.inner.lock().sink_of(key);
        if let Some(sink) = sink
            && sink.tx.send(ev).is_ok()
        {
            (sink.wake)();
        }
    }

    /// Mémorise les modificateurs et prévient la surface `key` s'ils ont changé.
    fn set_modifiers_for(&mut self, key: u64, m: HostModifiers) {
        if self.mods != m {
            self.mods = m;
            self.emit_to(key, HostEvent::Modifiers(m));
        }
    }

    /// Mémorise les modificateurs et prévient l'hôte s'ils ont changé.
    fn set_modifiers(&mut self, m: HostModifiers) {
        if self.mods != m {
            self.mods = m;
            let key = {
                let sh = self.inner.lock();
                sh.kb_focus.or(sh.dock_key())
            };
            if let Some(key) = key {
                self.emit_to(key, HostEvent::Modifiers(m));
            }
        }
    }

    fn with_toplevel(&mut self, proxy: &ZwlrForeignToplevelHandleV1, f: impl FnOnce(&mut Toplevel)) {
        let mut sh = self.inner.lock();
        if let Some(t) = sh.toplevels.iter_mut().find(|t| &t.handle == proxy) {
            f(t);
        }
    }
}

// ── sctk : compositeur / sorties / seat / layer-shell ─────────────────────────────────────────

/// Aligne le buffer du dock sur son échelle effective et renvoie l'événement `Configure` à envoyer à l'hôte.
/// * échelle fractionnaire : `buffer_scale` reste à 1 et `wp_viewport` fixe la taille logique ;
/// * échelle entière : `buffer_scale` = échelle, pas de viewport.
fn sync_surface(surface: &wl_surface::WlSurface, viewport: &Option<WpViewport>, fractional: bool, scale: f32, configured: Option<(i32, i32)>) -> Option<HostEvent> {
    let (w, h) = configured?;
    if fractional {
        surface.set_buffer_scale(1);
        if let Some(vp) = viewport {
            vp.set_destination(w, h);
        }
    } else {
        surface.set_buffer_scale(scale.round().max(1.0) as i32);
        if let Some(vp) = viewport {
            vp.set_destination(-1, -1); // désactive le viewport
        }
    }
    surface.commit();
    Some(HostEvent::Configure { size: (w as u32, h as u32), scale })
}

fn sync_dock(d: &mut shared::Dock, compositor: &CompositorState) -> Option<HostEvent> {
    // La zone exclusive et la région d'entrée dépendent de l'échelle, qui peut changer avec la sortie.
    d.layer.set_exclusive_zone(d.zone());
    if let Err(e) = apply_input_region(d, compositor) {
        tracing::warn!("région d'entrée du dock : {e}");
    }
    sync_surface(&d.surface, &d.viewport, d.fractional, d.scale, d.configured)
}

fn sync_secondary(s: &mut Secondary) -> Option<HostEvent> {
    sync_surface(&s.surface, &s.viewport, s.fractional, s.scale, s.configured)
}

impl State {
    /// Applique `f` au dock **ou** à la surface secondaire portant `surface`, puis prévient son hôte.
    /// `f` renvoie `true` si la surface a effectivement changé d'échelle.
    fn with_surface_scale(&mut self, surface: &wl_surface::WlSurface, f: impl FnOnce(&mut f32, &mut bool) -> bool) {
        let key = key_of(surface);
        let ev = {
            let inner = self.inner.clone();
            let mut sh = inner.lock();
            if let Some(d) = sh.dock.as_mut().filter(|d| &d.surface == surface) {
                f(&mut d.scale, &mut d.fractional).then(|| sync_dock(d, &inner.compositor)).flatten()
            } else if let Some(sec) = sh.secondary.iter_mut().find(|x| &x.surface == surface) {
                f(&mut sec.scale, &mut sec.fractional).then(|| sync_secondary(sec)).flatten()
            } else {
                None
            }
        };
        if let Some(ev) = ev {
            self.emit_to(key, ev);
        }
    }
}

impl CompositorHandler for State {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, new_factor: i32) {
        // Échelle entière : sans effet quand une échelle fractionnaire est active pour cette surface.
        self.with_surface_scale(surface, |scale, fractional| {
            if *fractional {
                return false;
            }
            *scale = new_factor.max(1) as f32;
            true
        });
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, output: &wl_output::WlOutput) {
        let scale = self.outputs.info(output).map(|i| i.scale_factor.max(1) as f32);
        {
            let mut sh = self.inner.lock();
            if let Some(d) = sh.dock.as_mut().filter(|d| &d.surface == surface) {
                d.output = Some(output.clone());
            }
        }
        self.schedule_flush(); // la zone déclarée suit la sortie du dock
        self.with_surface_scale(surface, |cur, fractional| match scale {
            Some(s) if !*fractional && s != *cur => {
                *cur = s;
                true
            }
            _ => false,
        });
    }
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for State {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.refresh_outputs();
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.refresh_outputs();
    }
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.refresh_outputs_except(Some(&output));
    }
}

impl SeatHandler for State {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        if self.data_device.is_none()
            && let Some(m) = &self.data_manager
        {
            self.data_device = Some(m.get_data_device(qh, &seat));
        }
        let mut sh = self.inner.lock();
        if sh.seat.is_none() {
            sh.seat = Some(seat); // nécessaire à `activate` ; on garde le premier seat
        }
    }
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = Some(seat.get_keyboard(qh, Marker));
        }
        if cap == Capability::Pointer && self.inner.lock().themed.is_none() {
            // Surface dédiée au curseur : utilisée seulement par le repli `wl_cursor` (sans cursor-shape).
            let cursor_surface = self.inner.compositor.create_surface(qh);
            match self.seats.get_pointer_with_theme::<State, ()>(qh, &seat, self.shm.wl_shm(), cursor_surface, ThemeSpec::System) {
                Ok(p) => self.inner.lock().themed = Some(p),
                Err(e) => tracing::warn!("pointeur indisponible : {e}"),
            }
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Keyboard {
            if let Some(k) = self.keyboard.take() {
                k.release();
            }
            self.set_modifiers(HostModifiers::default());
        }
        if cap == Capability::Pointer {
            let mut sh = self.inner.lock();
            sh.pointer_on = None;
            if let Some(p) = sh.themed.take() {
                p.pointer().release();
            }
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        let mut sh = self.inner.lock();
        if sh.seat.as_ref() == Some(&seat) {
            sh.seat = None;
        }
    }
}

impl LayerShellHandler for State {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        let overlay = self.inner.lock().secondary.iter().find(|x| matches!(&x.role, Role::Overlay(l) if l.wl_surface() == layer.wl_surface())).map(|x| x.key);
        if let Some(key) = overlay {
            // Overlay fermé par le compositeur : l'hôte détruit ses objets puis appelle `close_surface`.
            self.emit_to(key, HostEvent::Closed);
            return;
        }
        // Le compositeur retire la surface du dock (ex. écran débranché). On la garde en vie tant que l'hôte n'a pas
        // libéré sa surface GPU : il la remplacera en répondant à `Reopen`.
        {
            let mut sh = self.inner.lock();
            let Some(d) = sh.dock.as_mut().filter(|d| d.layer.wl_surface() == layer.wl_surface()) else { return };
            d.lost = true;
            d.configured = None;
            let key = d.key();
            sh.pointer_on = sh.pointer_on.filter(|k| *k != key);
            sh.kb_focus = sh.kb_focus.filter(|k| *k != key);
            sh.reopen_attempts = sh.reopen_attempts.saturating_add(1);
        }
        self.emit_host(HostEvent::Closed);
        self.screen_dirty = true;
        self.schedule_flush();
        self.schedule_reopen();
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, configure: LayerSurfaceConfigure, _: u32) {
        let (w, h) = configure.new_size;
        let inner = self.inner.clone();
        let mut guard = inner.lock();
        let sh = &mut *guard;
        if let Some(d) = sh.dock.as_mut().filter(|d| d.layer.wl_surface() == layer.wl_surface()) {
            // (0, 0) = « choisis toi-même » : on garde la taille demandée.
            let size = if w > 0 && h > 0 { (w as i32, h as i32) } else { d.requested };
            d.configured = Some(size);
            let ev = sync_dock(d, &inner.compositor);
            if std::mem::take(&mut d.replay_icons) {
                for t in &sh.toplevels {
                    if let Some(rect) = t.icon_rect {
                        let l = layout::to_logical(compat::rect_from_px(rect), d.scale);
                        t.handle.set_rectangle(&d.surface, l.x, l.y, l.w.max(0), l.h.max(0));
                    }
                }
            }
            sh.reopen_attempts = 0;
            drop(guard);
            if let Some(ev) = ev {
                self.emit_host(ev);
            }
            self.schedule_flush();
        } else if let Some(sec) = sh.secondary.iter_mut().find(|x| matches!(&x.role, Role::Overlay(l) if l.wl_surface() == layer.wl_surface())) {
            // Overlay ancré aux 4 bords : le compositeur donne la taille de la sortie.
            let size = if w > 0 && h > 0 { (w as i32, h as i32) } else { sec.requested };
            sec.configured = Some(size);
            let (key, ev) = (sec.key, sync_secondary(sec));
            drop(guard);
            if let Some(ev) = ev {
                self.emit_to(key, ev);
            }
        }
    }
}

impl PointerHandler for State {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            let key = key_of(&e.surface);
            if !self.inner.lock().is_ours(key) {
                continue;
            }
            let (x, y) = (e.position.0 as f32, e.position.1 as f32);
            match &e.kind {
                PointerEventKind::Enter { .. } => {
                    {
                        let mut sh = self.inner.lock();
                        sh.pointer_on = Some(key);
                        sh.apply_cursor(&self.inner.conn); // le compositeur a oublié notre curseur
                    }
                    self.emit_to(key, HostEvent::PointerMoved { x, y });
                }
                PointerEventKind::Motion { .. } => self.emit_to(key, HostEvent::PointerMoved { x, y }),
                PointerEventKind::Leave { .. } => {
                    {
                        let mut sh = self.inner.lock();
                        if sh.pointer_on == Some(key) {
                            sh.pointer_on = None;
                        }
                    }
                    self.emit_to(key, HostEvent::PointerLeft);
                }
                PointerEventKind::Press { button, serial, .. } | PointerEventKind::Release { button, serial, .. } => {
                    let pressed = matches!(e.kind, PointerEventKind::Press { .. });
                    if pressed {
                        self.inner.lock().last_press_serial = *serial; // requis par `xdg_popup.grab`
                    }
                    // Codes evdev (linux/input-event-codes.h).
                    let button = match *button {
                        0x110 => HostButton::Primary,
                        0x111 => HostButton::Secondary,
                        0x112 => HostButton::Middle,
                        0x113 => HostButton::Extra1,
                        0x114 => HostButton::Extra2,
                        _ => continue,
                    };
                    self.emit_to(key, HostEvent::Button { pressed, button });
                }
                PointerEventKind::Axis { horizontal, vertical, .. } => {
                    // Wayland : valeur positive = vers le bas / la droite ; winit/egui : l'inverse en vertical.
                    let (dx, dy) = (-horizontal.absolute as f32, -vertical.absolute as f32);
                    if dx != 0.0 || dy != 0.0 {
                        self.emit_to(key, HostEvent::Scroll { dx, dy });
                    }
                }
            }
        }
    }
}

// ── xdg_popup / xdg_toplevel ──────────────────────────────────────────────────────────────────

impl PopupHandler for State {
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, popup: &Popup, config: PopupConfigure) {
        let mut sh = self.inner.lock();
        if let Some(sec) = sh.secondary.iter_mut().find(|x| x.is_popup(popup)) {
            sec.configured = Some(if config.width > 0 && config.height > 0 { (config.width, config.height) } else { sec.requested });
            let (key, ev) = (sec.key, sync_secondary(sec));
            drop(sh);
            self.emit_to(key, HostEvent::Placed { x: config.position.0, y: config.position.1 });
            if let Some(ev) = ev {
                self.emit_to(key, ev);
            }
        }
    }

    /// `popup_done` : grab perdu (clic extérieur, `Échap`…) ou popup rejeté par le compositeur.
    fn done(&mut self, _: &Connection, _: &QueueHandle<Self>, popup: &Popup) {
        let key = self.inner.lock().secondary.iter().find(|x| x.is_popup(popup)).map(|x| x.key);
        if let Some(key) = key {
            self.emit_to(key, HostEvent::Closed);
        }
    }
}

impl WindowHandler for State {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, window: &Window) {
        let key = self.inner.lock().secondary.iter().find(|x| matches!(&x.role, Role::Toplevel(w) if w.wl_surface() == window.wl_surface())).map(|x| x.key);
        if let Some(key) = key {
            self.emit_to(key, HostEvent::Closed);
        }
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, window: &Window, configure: WindowConfigure, _: u32) {
        let mut sh = self.inner.lock();
        if let Some(sec) = sh.secondary.iter_mut().find(|x| matches!(&x.role, Role::Toplevel(w) if w.wl_surface() == window.wl_surface())) {
            // `None` : « choisis toi-même » → taille demandée à l'ouverture (puis dernière taille connue).
            let fallback = sec.configured.unwrap_or(sec.requested);
            let (w, h) = configure.new_size;
            sec.configured = Some((w.map_or(fallback.0, |v| v.get() as i32), h.map_or(fallback.1, |v| v.get() as i32)));
            let (key, ev) = (sec.key, sync_secondary(sec));
            drop(sh);
            if let Some(ev) = ev {
                self.emit_to(key, ev);
            }
        }
    }
}

// ── glisser-déposer entrant (`wl_data_device`, `text/uri-list`) ──────────────────────────────

impl DataDeviceHandler for State {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, x: f64, y: f64, surface: &wl_surface::WlSurface) {
        let key = key_of(surface);
        if !self.inner.lock().is_ours(key) {
            return;
        }
        let Some(offer) = self.data_device.as_ref().and_then(|d| d.data().drag_offer()) else { return };
        if !offer.with_mime_types(|m| m.iter().any(|t| t == dnd::URI_LIST)) {
            offer.accept_mime_type(offer.serial, None); // type non pris en charge : curseur « interdit »
            return;
        }
        offer.set_actions(DndAction::Copy, DndAction::Copy);
        offer.accept_mime_type(offer.serial, Some(dnd::URI_LIST.to_string()));
        self.dnd = Some(Dnd { key, offer });
        self.emit_to(key, HostEvent::DragHover { x: x as f32, y: y as f32 });
    }

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, x: f64, y: f64) {
        if let Some(d) = &self.dnd {
            let key = d.key;
            self.emit_to(key, HostEvent::DragHover { x: x as f32, y: y as f32 });
        }
    }

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        // Après un dépôt (`drop_performed` a déjà pris la session), `leave` ne doit rien signaler.
        if let Some(d) = self.dnd.take() {
            self.emit_to(d.key, HostEvent::DragLeft);
        }
    }

    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}

    fn drop_performed(&mut self, conn: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        let Some(d) = self.dnd.take() else { return };
        // Offre « fraîche » : porte la dernière position.
        let offer = self.data_device.as_ref().and_then(|dd| dd.data().drag_offer()).unwrap_or(d.offer);
        let (x, y) = (offer.x as f32, offer.y as f32);
        let Ok(mut pipe) = offer.receive(dnd::URI_LIST.to_string()) else {
            offer.destroy();
            return;
        };
        let _ = conn.flush(); // la requête `receive` doit partir pour que la source écrive dans le tube
        let (sink, conn) = (self.inner.lock().sink_of(d.key), conn.clone());
        // Lecture bloquante hors du thread d'événements (la source écrit quand elle veut).
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            offer.finish();
            offer.destroy();
            let _ = conn.flush();
            let paths = dnd::parse_uri_list(&buf);
            if let (Some(sink), false) = (sink, paths.is_empty())
                && sink.tx.send(HostEvent::Drop { x, y, paths }).is_ok()
            {
                (sink.wake)();
            }
        });
    }
}

impl DataOfferHandler for State {
    fn source_actions(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: DndAction) {}
    fn selected_action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: DndAction) {}
}

impl ShmHandler for State {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for State {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_dispatch2!(State);
delegate_registry!(State);

/// Données utilisateur des objets liés : types locaux, pour ne pas chevaucher l'impl générique de
/// `delegate_dispatch2!` (sctk ≥ 0.21).
pub struct Marker;

// ── zwlr_foreign_toplevel_management_v1 ──────────────────────────────────────────────────────

impl Dispatch<ZwlrForeignToplevelManagerV1, Marker> for State {
    fn event(state: &mut Self, _: &ZwlrForeignToplevelManagerV1, event: manager_proto::Event, _: &Marker, _: &Connection, _: &QueueHandle<Self>) {
        match event {
            manager_proto::Event::Toplevel { toplevel } => {
                let id = toplevel.id().protocol_id() as u64;
                state.inner.lock().toplevels.push(Toplevel { handle: toplevel, id, icon_rect: None, pending: Fields::default(), current: Fields::default(), ready: false });
            }
            manager_proto::Event::Finished => {
                let mut sh = state.inner.lock();
                sh.has_toplevel_manager = false;
                sh.toplevels.clear();
                drop(sh);
                state.schedule_flush();
            }
            _ => {}
        }
    }

    event_created_child!(State, ZwlrForeignToplevelManagerV1, [
        manager_proto::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, Marker),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, Marker> for State {
    fn event(state: &mut Self, proxy: &ZwlrForeignToplevelHandleV1, event: handle_proto::Event, _: &Marker, _: &Connection, _: &QueueHandle<Self>) {
        use handle_proto::Event as E;
        match event {
            E::Title { title } => state.with_toplevel(proxy, |t| t.pending.title = title),
            E::AppId { app_id } => state.with_toplevel(proxy, |t| t.pending.app_id = app_id),
            E::State { state: raw } => {
                let (mut minimized, mut activated, mut maximized, mut fullscreen) = (false, false, false, false);
                for chunk in raw.as_chunks::<4>().0 {
                    match u32::from_ne_bytes(*chunk) {
                        x if x == handle_proto::State::Minimized as u32 => minimized = true,
                        x if x == handle_proto::State::Activated as u32 => activated = true,
                        x if x == handle_proto::State::Maximized as u32 => maximized = true,
                        x if x == handle_proto::State::Fullscreen as u32 => fullscreen = true,
                        _ => {}
                    }
                }
                state.with_toplevel(proxy, |t| {
                    t.pending.minimized = minimized;
                    t.pending.activated = activated;
                    t.pending.maximized = maximized;
                    t.pending.fullscreen = fullscreen;
                });
            }
            E::Parent { parent } => state.with_toplevel(proxy, |t| t.pending.has_parent = parent.is_some()),
            E::Done => {
                state.with_toplevel(proxy, |t| {
                    t.current = t.pending.clone();
                    t.ready = true;
                });
                state.schedule_flush();
            }
            E::Closed => {
                state.inner.lock().toplevels.retain(|t| &t.handle != proxy);
                proxy.destroy();
                state.schedule_flush();
            }
            // Sorties de la fenêtre : servent à savoir quel écran une fenêtre maximisée recouvre (masquage intelligent).
            E::OutputEnter { output } => state.with_toplevel(proxy, |t| {
                if !t.pending.outputs.contains(&output) {
                    t.pending.outputs.push(output);
                }
            }),
            E::OutputLeave { output } => state.with_toplevel(proxy, |t| t.pending.outputs.retain(|o| o != &output)),
            _ => {}
        }
    }
}

// ── wp_fractional_scale_v1 + wp_viewporter ───────────────────────────────────────────────────

impl Dispatch<WpFractionalScaleV1, Marker> for State {
    fn event(state: &mut Self, proxy: &WpFractionalScaleV1, event: wp_fractional_scale_v1::Event, _: &Marker, _: &Connection, _: &QueueHandle<Self>) {
        let wp_fractional_scale_v1::Event::PreferredScale { scale } = event else { return };
        // `scale` est en 120ᵉ : 180 = 1.5. Le compositeur l'annonce avant ou après la 1re `configure`.
        let target = {
            let sh = state.inner.lock();
            sh.dock
                .as_ref()
                .filter(|d| d.frac_obj.as_ref() == Some(proxy))
                .map(|d| d.surface.clone())
                .or_else(|| sh.secondary.iter().find(|x| x.frac_obj.as_ref() == Some(proxy)).map(|x| x.surface.clone()))
        };
        if let Some(surface) = target {
            state.with_surface_scale(&surface, |cur, fractional| {
                *fractional = true;
                *cur = (scale as f32 / 120.0).max(1.0);
                true
            });
        }
    }
}

// Ces trois interfaces n'ont aucun événement.
impl Dispatch<WpFractionalScaleManagerV1, Marker> for State {
    fn event(_: &mut Self, _: &WpFractionalScaleManagerV1, _: <WpFractionalScaleManagerV1 as Proxy>::Event, _: &Marker, _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<WpViewporter, Marker> for State {
    fn event(_: &mut Self, _: &WpViewporter, _: <WpViewporter as Proxy>::Event, _: &Marker, _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<WpViewport, Marker> for State {
    fn event(_: &mut Self, _: &WpViewport, _: <WpViewport as Proxy>::Event, _: &Marker, _: &Connection, _: &QueueHandle<Self>) {}
}

// ── wl_keyboard ───────────────────────────────────────────────────────────────────────────────
// sctk ne traduit le clavier qu'avec `xkbcommon` (désactivé dans nos pins) : on relaie les événements bruts
// (keymap, code evdev, masques de modificateurs) ; c'est l'hôte de rendu qui fait la traduction xkb → egui.

impl Dispatch<wl_keyboard::WlKeyboard, Marker> for State {
    fn event(state: &mut Self, _: &wl_keyboard::WlKeyboard, event: wl_keyboard::Event, _: &Marker, _: &Connection, _: &QueueHandle<Self>) {
        use wl_keyboard::Event as E;
        match event {
            E::Keymap { fd, size, .. } => {
                let mut buf = Vec::with_capacity(size as usize);
                if std::fs::File::from(fd).take(size as u64).read_to_end(&mut buf).is_ok() && !buf.is_empty() {
                    let text: std::sync::Arc<[u8]> = buf.into();
                    let (focus, generation) = {
                        let mut sh = state.inner.lock();
                        let generation = sh.keymap.as_ref().map_or(1, |(g, _)| g + 1);
                        sh.keymap = Some((generation, text.clone()));
                        (sh.kb_focus, generation)
                    };
                    // Un keymap peut changer pendant le focus (disposition, clavier virtuel) : la surface focalisée
                    // doit le recevoir tout de suite, pas seulement à son prochain `enter`.
                    if let Some(f) = focus {
                        state.emit_to(f, HostEvent::KeyboardKeymap { generation, text });
                    }
                }
            }
            E::Enter { surface, .. } => {
                let key = key_of(&surface);
                let (ours, keymap, repeat) = {
                    let mut sh = state.inner.lock();
                    let ours = sh.is_ours(key);
                    if ours {
                        sh.kb_focus = Some(key);
                    }
                    (ours, sh.keymap.clone(), sh.repeat)
                };
                if ours {
                    if let Some((generation, text)) = keymap {
                        state.emit_to(key, HostEvent::KeyboardKeymap { generation, text });
                    }
                    if let Some((rate, delay)) = repeat {
                        state.emit_to(key, HostEvent::KeyboardRepeat { rate, delay });
                    }
                }
            }
            // `leave` remet tout à zéro (une touche relâchée hors focus ne serait jamais signalée).
            E::Leave { surface, .. } => {
                let key = key_of(&surface);
                let was_focus = {
                    let mut sh = state.inner.lock();
                    let was = sh.kb_focus == Some(key);
                    if was {
                        sh.kb_focus = None;
                    }
                    was
                };
                if was_focus {
                    state.emit_to(key, HostEvent::KeyboardLeft);
                    state.set_modifiers_for(key, HostModifiers::default());
                }
            }
            E::Key { key: keycode, state: ks, .. } => {
                let focus = state.inner.lock().kb_focus;
                if let Some(f) = focus {
                    let pressed = matches!(ks, smithay_client_toolkit::reexports::client::WEnum::Value(wl_keyboard::KeyState::Pressed));
                    state.emit_to(f, HostEvent::Key { keycode, pressed });
                }
            }
            E::Modifiers { mods_depressed, mods_latched, mods_locked, group, .. } => {
                let focus = state.inner.lock().kb_focus;
                if let Some(f) = focus {
                    state.emit_to(f, HostEvent::KeyboardModifiers { depressed: mods_depressed, latched: mods_latched, locked: mods_locked, group });
                    state.set_modifiers_for(f, HostModifiers::from_xkb(mods_depressed, mods_latched));
                }
            }
            E::RepeatInfo { rate, delay } => {
                let focus = {
                    let mut sh = state.inner.lock();
                    sh.repeat = Some((rate, delay));
                    sh.kb_focus
                };
                if let Some(f) = focus {
                    state.emit_to(f, HostEvent::KeyboardRepeat { rate, delay });
                }
            }
            _ => {}
        }
    }
}
