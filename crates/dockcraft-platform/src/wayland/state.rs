//! État propriétaire de la file d'événements Wayland (thread `dockcraft-wayland`) : handlers sctk
//! (sorties, seat, layer-shell, compositeur) et `Dispatch` de `zwlr_foreign_toplevel_management_v1`.

use super::layout::Rect;
use super::shared::{self, Dock, Fields, HostButton, HostEvent, HostModifiers, Inner, OutputRec, Toplevel};
use crate::backend::BackendEvent;
use smithay_client_toolkit::compositor::CompositorHandler;
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::protocols::wp::{
    fractional_scale::v1::client::{wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, wp_fractional_scale_v1::{self, WpFractionalScaleV1}},
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::LoopHandle;
use smithay_client_toolkit::reexports::client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface};
use smithay_client_toolkit::reexports::client::{
    event_created_child, Connection, Dispatch, Proxy, QueueHandle,
};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler, ThemeSpec};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::wlr_layer::{LayerShellHandler, LayerSurface, LayerSurfaceConfigure};
use smithay_client_toolkit::{delegate_dispatch2, delegate_registry, registry_handlers};
use std::sync::Arc;
use std::time::Duration;
use smithay_client_toolkit::reexports::protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::{
    self as handle_proto, ZwlrForeignToplevelHandleV1,
};
use smithay_client_toolkit::reexports::protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::{
    self as manager_proto, ZwlrForeignToplevelManagerV1,
};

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
    /// `wl_keyboard` brut (sctk ne gère le clavier qu'avec `xkbcommon`, feature désactivée) : modificateurs seulement.
    pub keyboard: Option<wl_keyboard::WlKeyboard>,
    pub mods: HostModifiers,
}

impl State {
    /// Reconstruit `shared.outputs` depuis sctk (noms, rectangle logique, échelle).
    pub fn refresh_outputs(&mut self) {
        let mut recs = Vec::new();
        for wl in self.outputs.outputs() {
            let Some(info) = self.outputs.info(&wl) else { continue };
            let scale = info.scale_factor.max(1);
            let scale_f = scale as f32;
            let (lx, ly) = info.logical_position.unwrap_or(info.location);
            let (lw, lh) = info.logical_size.unwrap_or_else(|| {
                info.modes
                    .iter()
                    .find(|m| m.current)
                    .map(|m| (m.dimensions.0 / scale, m.dimensions.1 / scale))
                    .unwrap_or((0, 0))
            });
            recs.push(OutputRec {
                name: info.name.clone().unwrap_or_else(|| format!("output-{}", wl.id().protocol_id())),
                wl,
                logical: Rect::new(lx, ly, lw, lh),
                scale: scale_f,
            });
        }
        self.inner.lock().outputs = recs;
        self.screen_dirty = true;
        self.schedule_flush();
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
        let Some(stream) = sh.stream.clone() else { return };
        let mut sent = false;
        let mut dead = false;

        if std::mem::take(&mut self.screen_dirty) {
            dead |= stream.tx.send(BackendEvent::ScreenChanged).is_err();
            sent = true;
        }
        let views = shared::views(&sh);
        if sh.last_sent.as_ref() != Some(&views) {
            let snap = shared::build_snapshot(&views, &self.inner.index);
            dead |= stream.tx.send(BackendEvent::Snapshot(snap)).is_err();
            sh.last_sent = Some(views);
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
        if let Some(sink) = sink {
            if sink.tx.send(ev).is_ok() {
                (sink.wake)();
            }
        }
    }

    /// Mémorise les modificateurs et prévient l'hôte s'ils ont changé.
    fn set_modifiers(&mut self, m: HostModifiers) {
        if self.mods != m {
            self.mods = m;
            self.emit_host(HostEvent::Modifiers(m));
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
fn sync_dock(d: &mut Dock) -> Option<HostEvent> {
    let (w, h) = d.configured?;
    if d.fractional {
        d.surface.set_buffer_scale(1);
        if let Some(vp) = &d.viewport {
            vp.set_destination(w, h);
        }
    } else {
        d.surface.set_buffer_scale(d.scale.round().max(1.0) as i32);
        if let Some(vp) = &d.viewport {
            vp.set_destination(-1, -1); // désactive le viewport
        }
    }
    d.surface.commit();
    Some(HostEvent::Configure { size: (w as u32, h as u32), scale: d.scale })
}

impl CompositorHandler for State {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, new_factor: i32) {
        let mut sh = self.inner.lock();
        let ev = sh.dock.as_mut().filter(|d| &d.surface == surface && !d.fractional).and_then(|d| {
            d.scale = new_factor.max(1) as f32;
            sync_dock(d)
        });
        drop(sh);
        if let Some(ev) = ev {
            self.emit_host(ev);
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, output: &wl_output::WlOutput) {
        let scale = self.outputs.info(output).map(|i| i.scale_factor.max(1) as f32);
        let mut sh = self.inner.lock();
        let ev = sh.dock.as_mut().filter(|d| &d.surface == surface).and_then(|d| {
            d.output = Some(output.clone());
            match scale {
                Some(s) if !d.fractional && s != d.scale => {
                    d.scale = s;
                    sync_dock(d)
                }
                _ => None,
            }
        });
        drop(sh);
        if let Some(ev) = ev {
            self.emit_host(ev);
        }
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
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.refresh_outputs();
    }
}

impl SeatHandler for State {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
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
            sh.pointer_inside = false;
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
        // Le compositeur retire la surface (ex. écran débranché) : l'UI devra rappeler `setup_dock_window`.
        let mut sh = self.inner.lock();
        if sh.dock.as_ref().is_some_and(|d| d.layer.wl_surface() == layer.wl_surface()) {
            sh.dock = None;
        }
        drop(sh);
        self.emit_host(HostEvent::Closed);
        self.screen_dirty = true;
        self.schedule_flush();
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, configure: LayerSurfaceConfigure, _: u32) {
        let mut sh = self.inner.lock();
        if let Some(d) = sh.dock.as_mut().filter(|d| d.layer.wl_surface() == layer.wl_surface()) {
            let (w, h) = configure.new_size;
            // (0, 0) = « choisis toi-même » : on garde la taille demandée.
            let size = if w > 0 && h > 0 { (w as i32, h as i32) } else { d.requested };
            d.configured = Some(size);
            let ev = sync_dock(d);
            drop(sh);
            if let Some(ev) = ev {
                self.emit_host(ev);
            }
        }
    }
}

impl PointerHandler for State {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        let dock_surface = self.inner.lock().dock.as_ref().map(|d| d.surface.clone());
        for e in events.iter().filter(|e| Some(&e.surface) == dock_surface.as_ref()) {
            let (x, y) = (e.position.0 as f32, e.position.1 as f32);
            match &e.kind {
                PointerEventKind::Enter { .. } => {
                    {
                        let mut sh = self.inner.lock();
                        sh.pointer_inside = true;
                        sh.apply_cursor(&self.inner.conn); // le compositeur a oublié notre curseur
                    }
                    self.emit_host(HostEvent::PointerMoved { x, y });
                }
                PointerEventKind::Motion { .. } => self.emit_host(HostEvent::PointerMoved { x, y }),
                PointerEventKind::Leave { .. } => {
                    self.inner.lock().pointer_inside = false;
                    self.emit_host(HostEvent::PointerLeft);
                }
                PointerEventKind::Press { button, .. } | PointerEventKind::Release { button, .. } => {
                    let pressed = matches!(e.kind, PointerEventKind::Press { .. });
                    // Codes evdev (linux/input-event-codes.h).
                    let button = match *button {
                        0x110 => HostButton::Primary,
                        0x111 => HostButton::Secondary,
                        0x112 => HostButton::Middle,
                        0x113 => HostButton::Extra1,
                        0x114 => HostButton::Extra2,
                        _ => continue,
                    };
                    self.emit_host(HostEvent::Button { pressed, button });
                }
                PointerEventKind::Axis { horizontal, vertical, .. } => {
                    // Wayland : valeur positive = vers le bas / la droite ; winit/egui : l'inverse en vertical.
                    let (dx, dy) = (-horizontal.absolute as f32, -vertical.absolute as f32);
                    if dx != 0.0 || dy != 0.0 {
                        self.emit_host(HostEvent::Scroll { dx, dy });
                    }
                }
            }
        }
    }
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
    fn event(
        state: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        event: manager_proto::Event,
        _: &Marker,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            manager_proto::Event::Toplevel { toplevel } => {
                let id = toplevel.id().protocol_id() as u64;
                state.inner.lock().toplevels.push(Toplevel {
                    handle: toplevel,
                    id,
                    pending: Fields::default(),
                    current: Fields::default(),
                    ready: false,
                });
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
    fn event(
        state: &mut Self,
        proxy: &ZwlrForeignToplevelHandleV1,
        event: handle_proto::Event,
        _: &Marker,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use handle_proto::Event as E;
        match event {
            E::Title { title } => state.with_toplevel(proxy, |t| t.pending.title = title),
            E::AppId { app_id } => state.with_toplevel(proxy, |t| t.pending.app_id = app_id),
            E::State { state: raw } => {
                let (mut minimized, mut activated) = (false, false);
                for chunk in raw.chunks_exact(4) {
                    match u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) {
                        x if x == handle_proto::State::Minimized as u32 => minimized = true,
                        x if x == handle_proto::State::Activated as u32 => activated = true,
                        _ => {}
                    }
                }
                state.with_toplevel(proxy, |t| {
                    t.pending.minimized = minimized;
                    t.pending.activated = activated;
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
            _ => {} // output_enter / output_leave : sans objet pour le dock
        }
    }
}

// ── wp_fractional_scale_v1 + wp_viewporter ───────────────────────────────────────────────────

impl Dispatch<WpFractionalScaleV1, Marker> for State {
    fn event(state: &mut Self, proxy: &WpFractionalScaleV1, event: wp_fractional_scale_v1::Event, _: &Marker, _: &Connection, _: &QueueHandle<Self>) {
        let wp_fractional_scale_v1::Event::PreferredScale { scale } = event else { return };
        // `scale` est en 120ᵉ : 180 = 1.5. Le compositeur l'annonce avant ou après la 1re `configure`.
        let mut sh = state.inner.lock();
        let ev = sh.dock.as_mut().filter(|d| d.frac_obj.as_ref() == Some(proxy)).and_then(|d| {
            d.fractional = true;
            d.scale = (scale as f32 / 120.0).max(1.0);
            sync_dock(d)
        });
        drop(sh);
        if let Some(ev) = ev {
            state.emit_host(ev);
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

// ── wl_keyboard (modificateurs uniquement) ───────────────────────────────────────────────────

impl Dispatch<wl_keyboard::WlKeyboard, Marker> for State {
    fn event(state: &mut Self, _: &wl_keyboard::WlKeyboard, event: wl_keyboard::Event, _: &Marker, _: &Connection, _: &QueueHandle<Self>) {
        use wl_keyboard::Event as E;
        let on_dock = |state: &State, surface: &wl_surface::WlSurface| state.inner.lock().dock.as_ref().is_some_and(|d| &d.surface == surface);
        match event {
            // Le compositeur n'envoie `modifiers` qu'au client qui a le focus clavier ; `leave` remet tout à zéro
            // (une touche relâchée hors focus ne serait jamais signalée).
            E::Leave { surface, .. } if on_dock(state, &surface) => state.set_modifiers(HostModifiers::default()),
            E::Modifiers { mods_depressed, mods_latched, .. } => state.set_modifiers(HostModifiers::from_xkb(mods_depressed, mods_latched)),
            _ => {} // `keymap` : le descripteur reçu est fermé à sa destruction ; `key`, `enter`, `repeat_info` inutilisés
        }
    }
}
