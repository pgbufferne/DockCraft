//! Thread Wayland : file d'événements, état des fenêtres (`zwlr_foreign_toplevel_management_v1`)
//! et des écrans (`wl_output` + `xdg-output`).

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use dockcraft_core::{PxRect, WindowId, WindowInfo};
use smithay_client_toolkit::{
    delegate_dispatch2, delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::{
        client::{
            Connection, Dispatch, Proxy, QueueHandle, event_created_child,
            globals::registry_queue_init,
            protocol::{wl_output, wl_seat},
        },
        protocols_wlr::foreign_toplevel::v1::client::{
            zwlr_foreign_toplevel_handle_v1::{self as handle_ev, ZwlrForeignToplevelHandleV1},
            zwlr_foreign_toplevel_manager_v1::{self as manager_ev, ZwlrForeignToplevelManagerV1},
        },
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
};

use super::{Shared, lock};
use crate::{
    backend::{BackendError, BackendEvent, DesktopSnapshot, MonitorInfo, Result},
    desktop_entry::{DesktopIndex, WindowHints},
};

/// Données utilisateur des objets liés ; types locaux pour ne pas chevaucher l'impl générique de
/// `delegate_dispatch2!`.
struct Marker;
struct HandleId(u64);

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

struct Toplevel {
    id: u64,
    handle: ZwlrForeignToplevelHandleV1,
    title: String,
    app_id: String,
    minimized: bool,
    activated: bool,
    /// `done` reçu au moins une fois : avant, les propriétés sont incomplètes.
    ready: bool,
}

struct State {
    registry: RegistryState,
    output: OutputState,
    shared: Arc<Shared>,
    index: Arc<DesktopIndex>,
    toplevels: Vec<Toplevel>,
}

/// Se connecte, effectue deux allers-retours (annonce des écrans, puis des fenêtres) pour que
/// l'état initial soit prêt au retour, et lance le thread de dispatch.
pub(super) fn start(conn: &Connection, shared: Arc<Shared>, index: Arc<DesktopIndex>) -> Result<()> {
    let proto = |e: &dyn std::fmt::Display| BackendError::Protocol(e.to_string());
    let (globals, mut queue) = registry_queue_init::<State>(conn).map_err(|e| proto(&e))?;
    let qh = queue.handle();

    let manager = globals.bind::<ZwlrForeignToplevelManagerV1, _, _>(&qh, 1..=3, Marker).ok();
    shared.has_toplevel.store(manager.is_some(), Ordering::Relaxed);
    if manager.is_none() {
        tracing::warn!("le compositeur n'expose pas zwlr_foreign_toplevel_management_v1 : pas de liste de fenêtres");
    }
    *lock(&shared.seat) = globals.bind::<wl_seat::WlSeat, _, _>(&qh, 1..=1, Marker).ok();

    let mut state = State { registry: RegistryState::new(&globals), output: OutputState::new(&globals, &qh), shared: Arc::clone(&shared), index, toplevels: Vec::new() };
    queue.roundtrip(&mut state).map_err(|e| proto(&e))?;
    queue.roundtrip(&mut state).map_err(|e| proto(&e))?;
    state.refresh_monitors();
    state.publish(false);

    std::thread::Builder::new()
        .name("dockcraft-wayland".into())
        .spawn(move || {
            let _manager = manager; // vit autant que le thread
            loop {
                if let Err(e) = queue.blocking_dispatch(&mut state) {
                    tracing::error!("flux d'événements Wayland arrêté: {e}");
                    return;
                }
            }
        })
        .map_err(BackendError::from)?;
    Ok(())
}

impl State {
    /// Reconstruit l'instantané ; l'émet seulement s'il a changé (ou si `force`).
    fn publish(&mut self, notify: bool) {
        let mut windows = Vec::new();
        let mut active = None;
        for t in self.toplevels.iter().filter(|t| t.ready) {
            let app = (!t.app_id.is_empty()).then_some(t.app_id.as_str());
            let hints = WindowHints { wm_class: app, wm_instance: None, gtk_application_id: app, pid: None };
            windows.push(WindowInfo {
                id: WindowId(t.id),
                title: t.title.clone(),
                wm_class: app.map(String::from),
                gtk_app_id: app.map(String::from),
                app_id: self.index.resolve(&hints).map(|e| e.id.clone()),
                minimized: t.minimized,
                ..Default::default()
            });
            if t.activated {
                active = Some(WindowId(t.id));
            }
        }
        let snap = DesktopSnapshot { windows, active };
        *lock(&self.shared.handles) = self.toplevels.iter().filter(|t| t.ready).map(|t| (t.id, t.handle.clone())).collect();
        let changed = {
            let mut cur = lock(&self.shared.snapshot);
            let changed = *cur != snap;
            *cur = snap.clone();
            changed
        };
        if notify && changed {
            self.shared.notify(BackendEvent::Snapshot(snap));
        }
    }

    fn refresh_monitors(&mut self) {
        let monitors: Vec<MonitorInfo> = self
            .output
            .outputs()
            .filter_map(|o| self.output.info(&o))
            .map(|i| {
                let (x, y) = i.logical_position.unwrap_or(i.location);
                let (w, h) = i.logical_size.unwrap_or_else(|| i.modes.iter().find(|m| m.current).map_or((0, 0), |m| m.dimensions));
                MonitorInfo { name: i.name.clone().unwrap_or_else(|| format!("output-{}", i.id)), rect: PxRect::new(x, y, w.max(0) as u32, h.max(0) as u32), primary: false }
            })
            .collect();
        let mut monitors = monitors;
        if let Some(first) = monitors.first_mut() {
            first.primary = true;
        }
        *lock(&self.shared.monitors) = monitors;
    }

    fn screens_changed(&mut self) {
        self.refresh_monitors();
        self.shared.notify(BackendEvent::ScreenChanged);
    }

    fn toplevel_mut(&mut self, id: u64) -> Option<&mut Toplevel> {
        self.toplevels.iter_mut().find(|t| t.id == id)
    }
}

// ───────────────────────────── foreign-toplevel ─────────────────────────────

impl Dispatch<ZwlrForeignToplevelManagerV1, Marker> for State {
    fn event(state: &mut Self, _: &ZwlrForeignToplevelManagerV1, event: manager_ev::Event, _: &Marker, _: &Connection, _: &QueueHandle<Self>) {
        if let manager_ev::Event::Toplevel { toplevel } = event {
            let id = toplevel.data::<HandleId>().map_or(0, |d| d.0);
            state.toplevels.push(Toplevel { id, handle: toplevel, title: String::new(), app_id: String::new(), minimized: false, activated: false, ready: false });
        }
        // `Finished` : le compositeur arrête le protocole ; l'état courant reste affiché.
    }

    event_created_child!(State, ZwlrForeignToplevelManagerV1, [
        manager_ev::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, HandleId(next_id())),
    ]);
}

/// États du protocole (`state` est un tableau de `u32` little-endian natifs).
const STATE_MINIMIZED: u32 = 1;
const STATE_ACTIVATED: u32 = 2;

impl Dispatch<ZwlrForeignToplevelHandleV1, HandleId> for State {
    fn event(state: &mut Self, handle: &ZwlrForeignToplevelHandleV1, event: handle_ev::Event, data: &HandleId, _: &Connection, _: &QueueHandle<Self>) {
        use handle_ev::Event as E;
        let id = &data.0;
        match event {
            E::Title { title } => {
                if let Some(t) = state.toplevel_mut(*id) {
                    t.title = title;
                }
            }
            E::AppId { app_id } => {
                if let Some(t) = state.toplevel_mut(*id) {
                    t.app_id = app_id;
                }
            }
            E::State { state: raw } => {
                let flags: Vec<u32> = raw.chunks_exact(4).map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]])).collect();
                if let Some(t) = state.toplevel_mut(*id) {
                    t.minimized = flags.contains(&STATE_MINIMIZED);
                    t.activated = flags.contains(&STATE_ACTIVATED);
                }
            }
            E::Done => {
                if let Some(t) = state.toplevel_mut(*id) {
                    t.ready = true;
                }
                state.publish(true);
            }
            E::Closed => {
                state.toplevels.retain(|t| t.id != *id);
                handle.destroy();
                state.publish(true);
            }
            _ => {} // output_enter / output_leave / parent : inutilisés pour l'instant
        }
    }
}

// ───────────────────────────── seat, écrans, registre ─────────────────────────────

impl Dispatch<wl_seat::WlSeat, Marker> for State {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &Marker, _: &Connection, _: &QueueHandle<Self>) {}
}

impl OutputHandler for State {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.screens_changed();
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.screens_changed();
    }
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.screens_changed();
    }
}

delegate_dispatch2!(State);
delegate_registry!(State);

impl ProvidesRegistryState for State {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}
