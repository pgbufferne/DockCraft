//! Backend Wayland de `dockcraft-platform` : `wlr-layer-shell` (ancrage du dock, zone exclusive,
//! région d'entrée) et `zwlr-foreign-toplevel-management-v1` (liste des fenêtres, activer / réduire /
//! fermer, rectangle d'icône) au-dessus de `smithay-client-toolkit`.
//!
//! Limites assumées (voir `docs/ABSTRACTION_LAYER.md`) :
//! * compositeurs wlroots-like (sway, Hyprland, river, labwc…) ; GNOME/Mutter n'expose aucun des deux protocoles ;
//! * pas de géométrie de fenêtre ni de PID ni de « demande d'attention » → `active_geometry = None`, sauf si la fenêtre active
//!   est maximisée ou en plein écran (alors la sortie entière : c'est le seul recouvrement que les protocoles standards permettent
//!   d'affirmer),
//!   `pid = None`, `demands_attention = false` ; `background_apps` toujours vide ;
//! * pas de miniatures (`window_thumbnail` garde son défaut `Ok(None)`) ni de sonde du pointeur global.

mod capture;
mod compat;
mod dnd;
mod dodge;
mod layout;
mod secondary;
mod shared;
mod state;

use crate::backend::{BackendEvent, Capabilities, DesktopBackend, DesktopSnapshot, IconImage, NativeWindowId, ScreenInfo, StrutReservation, WakeFn};
use crate::desktop_entry::DesktopIndex;
use compat::{EventSender, Result, err_connection, err_no_window, err_protocol, err_unsupported};
use dockcraft_core::{DockPosition, PxRect, WindowId};
use layout::Edge;
pub use layout::buffer_size;
pub use secondary::{PopupSpec, ToplevelSpec, close_surface, dock_rect, open_overlay, open_popup, open_toplevel, set_surface_cursor};
use shared::{Dock, HostSink, Inner, Shared, Stream};
pub use shared::{HostButton, HostCursor, HostEvent, HostKeyboard, HostModifiers};
use smithay_client_toolkit::compositor::{CompositorState, Region};
use smithay_client_toolkit::data_device_manager::DataDeviceManagerState;
use smithay_client_toolkit::output::OutputState;
use smithay_client_toolkit::reexports::calloop::{EventLoop, LoopHandle};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::client::{Connection, EventQueue, Proxy};
use smithay_client_toolkit::reexports::protocols::wp::{fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, viewporter::client::wp_viewporter::WpViewporter};
use smithay_client_toolkit::reexports::protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1;
use smithay_client_toolkit::registry::RegistryState;
use smithay_client_toolkit::seat::SeatState;
pub use smithay_client_toolkit::seat::pointer::CursorIcon;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell};
use smithay_client_toolkit::shell::xdg::XdgShell;
use smithay_client_toolkit::shm::Shm;
use state::{Marker, State};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, Weak};

/// Règle le focus clavier de la surface du dock. Défaut : [`HostKeyboard::None`] — le compositeur n'envoie alors
/// aucun modificateur à l'hôte. Mémorisé : `setup_dock_window` ne le réinitialise pas.
pub fn set_host_keyboard(mode: HostKeyboard) -> Result<()> {
    let inner = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).upgrade().ok_or_else(|| err_connection("backend Wayland non initialisé (appeler connect d'abord)"))?;
    let mut g = inner.lock();
    let dock = g.dock.as_mut().ok_or_else(|| err_protocol("surface du dock pas encore créée (host_handles)"))?;
    dock.keyboard = mode;
    dock.layer.set_keyboard_interactivity(keyboard_interactivity(mode));
    dock.layer.commit();
    drop(g);
    let _ = inner.conn.flush();
    Ok(())
}

pub(super) fn keyboard_interactivity(mode: HostKeyboard) -> KeyboardInteractivity {
    match mode {
        HostKeyboard::None => KeyboardInteractivity::None,
        HostKeyboard::OnDemand => KeyboardInteractivity::OnDemand,
        HostKeyboard::Exclusive => KeyboardInteractivity::Exclusive,
    }
}

/// Change le curseur affiché au-dessus du dock. Appelable depuis n'importe quel thread ; le choix est
/// mémorisé et rejoué à chaque entrée du pointeur. Utilise `wp_cursor_shape_v1` si le compositeur l'expose,
/// sinon le thème `wl_cursor` (XCURSOR_THEME / XCURSOR_SIZE).
pub fn set_host_cursor(cursor: HostCursor) {
    let Some(inner) = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).upgrade() else { return };
    let key = inner.lock().dock_key();
    if let Some(key) = key {
        set_surface_cursor(key, cursor);
    }
}

/// `true` si la connexion au compositeur est perdue : l'hôte ne doit plus rien dessiner ni détruire côté GPU.
pub fn connection_lost() -> bool {
    current_inner().is_some_and(|i| !i.lock().alive)
}

/// Instance courante (`None` avant `connect`), pour les fonctions libres du module.
pub(crate) fn current_inner() -> Option<Arc<Inner>> {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).upgrade()
}

/// Abonne l'hôte de rendu aux événements de la surface du dock (configuration, pointeur).
/// L'état courant (`Configure`) est rejoué immédiatement si la surface est déjà configurée.
pub fn host_events(tx: std::sync::mpsc::Sender<HostEvent>, wake: crate::backend::WakeFn) -> Result<()> {
    let inner = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).upgrade().ok_or_else(|| err_connection("backend Wayland non initialisé (appeler connect d'abord)"))?;
    let mut g = inner.lock();
    if let Some(d) = g.dock.as_ref().filter(|d| d.configured.is_some()) {
        let (w, h) = d.size();
        let _ = tx.send(HostEvent::Configure { size: (w as u32, h as u32), scale: d.scale });
    }
    if !g.alive {
        let _ = tx.send(HostEvent::Disconnected); // perdue avant l'abonnement
    }
    g.host = Some(HostSink { tx, wake: wake.clone() });
    drop(g);
    wake();
    Ok(())
}

/// Instance courante, pour `host_handles()` (un seul dock par session).
static CURRENT: Mutex<Weak<Inner>> = Mutex::new(Weak::new());

/// Pointeurs bruts à passer à `raw-window-handle` (`WaylandDisplayHandle` / `WaylandWindowHandle`)
/// pour que l'hôte de rendu (egui-wgpu) dessine **dans la surface layer-shell du backend**.
/// `surface` est aussi le `NativeWindowId` à passer à `setup_dock_window` & co.
#[derive(Clone, Copy, Debug)]
pub struct WaylandHostHandles {
    pub display: NonNull<c_void>,
    pub surface: NonNull<c_void>,
}

impl WaylandHostHandles {
    pub fn native_window_id(&self) -> NativeWindowId {
        self.surface.as_ptr() as usize as u64
    }
}

/// Crée (une seule fois) la surface du dock et renvoie ses poignées natives.
/// `output` : nom de la sortie voulue (`wl_output.name`) ; `None` = choix du compositeur.
/// Une layer-surface ne peut pas changer de sortie après création : pour cela, il faut recréer l'hôte.
pub fn host_handles(output: Option<&str>) -> Result<WaylandHostHandles> {
    let inner = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).upgrade().ok_or_else(|| err_connection("backend Wayland non initialisé (appeler create_backend d'abord)"))?;
    let shell = inner.layer_shell.as_ref().ok_or_else(|| err_unsupported("wlr-layer-shell"))?;
    let mut g = inner.lock();
    if !g.alive {
        return Err(err_connection("connexion au compositeur perdue"));
    }
    let lost = g.dock.as_ref().is_some_and(|d| d.lost);
    if lost && g.outputs.is_empty() {
        return Err(err_protocol("aucune sortie wl_output : surface du dock en attente"));
    }
    if g.dock.is_none() || lost {
        let out = output.and_then(|n| g.outputs.iter().find(|o| o.name == n)).map(|o| o.wl.clone());
        let surface = inner.compositor.create_surface(&inner.qh);
        // Échelle fractionnaire : `preferred_scale` (en 120ᵉ) + viewport pour décorréler taille logique et buffer.
        let (frac_obj, viewport) = match (&inner.frac_manager, &inner.viewporter) {
            (Some(fm), Some(vp)) => (Some(fm.get_fractional_scale(&surface, &inner.qh, Marker)), Some(vp.get_viewport(&surface, &inner.qh, Marker))),
            _ => (None, None),
        };
        let layer = shell.create_layer_surface(&inner.qh, surface, Layer::Top, Some("dockcraft"), out.as_ref());
        layer.set_anchor(Anchor::BOTTOM);
        layer.set_size(1, 1); // taille provisoire, remplacée par `place_window`
        layer.set_exclusive_zone(0);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        let surface = layer.wl_surface().clone();
        let mut dock = Dock {
            id: surface.id().as_ptr() as usize as u64,
            lost: false,
            replay_icons: false,
            input_region: None,
            layer,
            surface,
            edge: Edge::Bottom,
            margin: 0,
            requested: (1, 1),
            placed: None,
            configured: None,
            reserve: None,
            output: out,
            scale: 1.0,
            fractional: false,
            viewport,
            frac_obj,
            keyboard: HostKeyboard::None,
            dodge_rect: None,
        };
        if let Some(old) = g.dock.take() {
            restore_dock(&mut dock, old);
        }
        g.dock = Some(dock);
    }
    let dock = g.dock.as_ref().expect("dock créé ci-dessus");
    let surface = NonNull::new(dock.surface.id().as_ptr() as *mut c_void).ok_or_else(|| err_protocol("wl_surface sans pointeur natif"))?;
    drop(g);
    let display = NonNull::new(inner.conn.backend().display_ptr() as *mut c_void).ok_or_else(|| err_connection("wl_display sans pointeur natif"))?;
    let _ = inner.conn.flush();
    Ok(WaylandHostHandles { display, surface })
}

pub struct WaylandBackend {
    inner: Arc<Inner>,
}

impl WaylandBackend {
    /// Se connecte au compositeur et démarre le thread `dockcraft-wayland`, qui possède la file
    /// d'événements (et donc `State`, non `Send`) pendant toute sa vie. Revient quand les globaux, les
    /// sorties et la liste initiale des fenêtres sont connus.
    pub fn connect(index: Arc<DesktopIndex>) -> Result<Self> {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<Arc<Inner>>>();
        std::thread::Builder::new().name("dockcraft-wayland".into()).spawn(move || run_worker(index, ready_tx)).map_err(err_connection)?;
        let inner = ready_rx.recv().map_err(|_| err_connection("le thread Wayland s'est arrêté pendant l'initialisation"))??;
        *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(&inner);
        Ok(Self { inner })
    }

    fn flush(&self) {
        let _ = self.inner.conn.flush();
    }
}

/// Initialise la connexion puis fait tourner la boucle calloop (jusqu'à erreur de connexion).
fn run_worker(index: Arc<DesktopIndex>, ready_tx: std::sync::mpsc::Sender<Result<Arc<Inner>>>) {
    let mut event_loop: EventLoop<'static, State> = match EventLoop::try_new() {
        Ok(l) => l,
        Err(e) => {
            let _ = ready_tx.send(Err(err_connection(e)));
            return;
        }
    };
    let (mut state, queue, conn) = match init(index, event_loop.handle()) {
        Ok(v) => v,
        Err(e) => {
            let _ = ready_tx.send(Err(e));
            return;
        }
    };
    let inner = state.inner.clone();

    // Roundtrips : sorties + seat, puis leurs événements (nom des sorties, `done` des fenêtres).
    // Les timers de coalescence armés ici partiront dès que la boucle tournera.
    let mut queue = queue;
    let warmup = queue.roundtrip(&mut state).and_then(|_| queue.roundtrip(&mut state)).map_err(err_connection);
    if let Err(e) = warmup {
        let _ = ready_tx.send(Err(e));
        return;
    }
    state.refresh_outputs();

    if let Err(e) = WaylandSource::new(conn, queue).insert(event_loop.handle()) {
        let _ = ready_tx.send(Err(err_connection(e.error)));
        return;
    }
    let _ = ready_tx.send(Ok(inner.clone()));

    loop {
        if let Err(e) = event_loop.dispatch(None, &mut state) {
            eprintln!("dockcraft: boucle Wayland arrêtée : {e}");
            break;
        }
    }
    // Compositeur disparu : sans ce signal, l'hôte attendrait des événements qui n'arriveront plus.
    let host = {
        let mut g = inner.lock();
        g.alive = false;
        g.host.clone()
    };
    if let Some(host) = host
        && host.tx.send(HostEvent::Disconnected).is_ok()
    {
        (host.wake)();
    }
}

fn init(index: Arc<DesktopIndex>, loop_handle: LoopHandle<'static, State>) -> Result<(State, EventQueue<State>, Connection)> {
    let conn = Connection::connect_to_env().map_err(err_connection)?;
    let (globals, queue) = registry_queue_init::<State>(&conn).map_err(err_connection)?;
    let qh = queue.handle();

    let compositor = CompositorState::bind(&globals, &qh).map_err(|e| err_protocol(format!("wl_compositor: {e}")))?;
    let layer_shell = LayerShell::bind(&globals, &qh).ok(); // absent sur GNOME : `capabilities()` l'indique
    let manager = globals.bind::<ZwlrForeignToplevelManagerV1, _, _>(&qh, 1..=3, Marker).ok();

    let inner = Arc::new(Inner {
        conn: conn.clone(),
        qh: qh.clone(),
        compositor,
        layer_shell,
        xdg_shell: XdgShell::bind(&globals, &qh).ok(),
        frac_manager: globals.bind::<WpFractionalScaleManagerV1, _, _>(&qh, 1..=1, Marker).ok(),
        viewporter: globals.bind::<WpViewporter, _, _>(&qh, 1..=1, Marker).ok(),
        index,
        capture: capture::Captures::bind(&globals, &qh),
        dodge_manager: globals.bind::<dodge::ZdockcraftDockManagerV1, _, _>(&qh, 1..=2, Marker).ok(),
        shared: Mutex::new(Shared { has_toplevel_manager: manager.is_some(), alive: true, ..Default::default() }),
    });
    let mut state = State {
        inner,
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        manager,
        loop_handle: Some(loop_handle),
        flush_armed: false,
        screen_dirty: false,
        keyboard: None,
        mods: HostModifiers::default(),
        data_manager: DataDeviceManagerState::bind(&globals, &qh).ok(),
        data_device: None,
        dnd: None,
        shm: Shm::bind(&globals, &qh).map_err(|e| err_protocol(format!("wl_shm: {e}")))?,
        ext_list: smithay_client_toolkit::foreign_toplevel_list::ForeignToplevelList::new(&globals, &qh),
    };
    // sctk n'appelle `SeatHandler::new_seat` que pour les seats apparus APRÈS le démarrage : ceux déjà
    // présents sont liés dans `SeatState::new`. On retient donc le premier explicitement (requis par `activate`).
    if let Some(seat) = state.seats.seats().next() {
        if let Some(m) = &state.data_manager {
            state.data_device = Some(m.get_data_device(&qh, &seat)); // glisser-déposer : un `wl_data_device` par seat
        }
        state.inner.lock().seat = Some(seat);
    }
    Ok((state, queue, conn))
}

fn anchor_for(edge: Edge) -> Anchor {
    match edge {
        Edge::Top => Anchor::TOP,
        Edge::Bottom => Anchor::BOTTOM,
        Edge::Left => Anchor::LEFT,
        Edge::Right => Anchor::RIGHT,
    }
}

fn set_margin(dock: &Dock) {
    let m = dock.margin;
    match dock.edge {
        Edge::Top => dock.layer.set_margin(m, 0, 0, 0),
        Edge::Right => dock.layer.set_margin(0, m, 0, 0),
        Edge::Bottom => dock.layer.set_margin(0, 0, m, 0),
        Edge::Left => dock.layer.set_margin(0, 0, 0, m),
    }
}

/// Reporte sur la nouvelle surface ce que l'UI avait réglé sur l'ancienne, puis détruit celle-ci. L'hôte a déjà libéré
/// sa surface GPU (il n'appelle `host_handles` qu'en réponse à `Reopen`).
fn restore_dock(new: &mut Dock, old: Dock) {
    new.id = old.id;
    new.replay_icons = true;
    new.edge = old.edge;
    new.margin = old.margin;
    new.requested = old.requested;
    new.placed = old.placed;
    new.reserve = old.reserve;
    new.keyboard = old.keyboard;
    new.dodge_rect = old.dodge_rect;
    new.input_region = old.input_region;
    if let Some(v) = &old.viewport {
        v.destroy();
    }
    if let Some(f) = &old.frac_obj {
        f.destroy();
    }
    drop(old.layer);

    new.layer.set_anchor(anchor_for(new.edge));
    new.layer.set_keyboard_interactivity(keyboard_interactivity(new.keyboard));
    new.layer.set_size(new.requested.0 as u32, new.requested.1 as u32);
    set_margin(new);
    new.layer.set_exclusive_zone(new.zone());
    new.layer.commit();
}

/// Pose sur la `wl_surface` du dock la région d'entrée mémorisée, à son échelle actuelle (sans `commit`).
fn apply_input_region(dock: &Dock, compositor: &CompositorState) -> Result<()> {
    match &dock.input_region {
        None => dock.surface.set_input_region(None), // toute la fenêtre
        Some(rects) => {
            let reg = Region::new(compositor).map_err(err_protocol)?;
            for l in rects.iter().filter_map(|r| layout::input_rect(compat::rect_from_px(*r), dock.scale)) {
                reg.add(l.x, l.y, l.w, l.h);
            }
            dock.surface.set_input_region(Some(reg.wl_region()));
        }
    }
    Ok(())
}

fn dock_mut(sh: &mut Shared, window: NativeWindowId) -> Result<&mut Dock> {
    sh.dock.as_mut().filter(|d| d.id == window).ok_or_else(|| err_no_window(window))
}

impl DesktopBackend for WaylandBackend {
    fn name(&self) -> &'static str {
        "wayland"
    }

    fn capabilities(&self) -> Capabilities {
        let g = self.inner.lock();
        // struts = zone exclusive layer-shell ; la région d'entrée est toujours disponible (wl_surface).
        let overlap = self.inner.dodge_manager.is_some() || g.has_toplevel_manager;
        compat::capabilities(self.inner.layer_shell.is_some(), true, g.has_toplevel_manager, g.has_toplevel_manager, overlap)
    }

    fn screen_info(&self) -> Result<ScreenInfo> {
        let g = self.inner.lock();
        if g.outputs.is_empty() {
            return Err(err_protocol("aucune sortie wl_output"));
        }
        let monitors = g
            .outputs
            .iter()
            .enumerate()
            // Pixels physiques absolus ; Wayland n'a pas de moniteur « principal » : le 1er fait office.
            .map(|(i, o)| compat::monitor(o.name.clone(), layout::to_physical(o.logical, g.output_scale(o)), i == 0))
            .collect();
        Ok(compat::screen_info(monitors))
    }

    fn setup_dock_window(&self, window: NativeWindowId, edge: DockPosition) -> Result<()> {
        if self.inner.layer_shell.is_none() {
            return Err(err_unsupported("wlr-layer-shell"));
        }
        let mut g = self.inner.lock();
        let dock = dock_mut(&mut g, window)?;
        dock.edge = compat::edge_from(edge);
        dock.margin = 0;
        dock.layer.set_layer(Layer::Top);
        dock.layer.set_anchor(anchor_for(dock.edge));
        dock.layer.set_keyboard_interactivity(keyboard_interactivity(dock.keyboard));
        dock.layer.set_size(dock.requested.0 as u32, dock.requested.1 as u32);
        set_margin(dock);
        dock.layer.set_exclusive_zone(dock.zone());
        dock.layer.commit();
        dodge::sync(&mut g, &self.inner);
        drop(g);
        self.flush();
        Ok(())
    }

    fn set_dodge_rect(&self, _window: NativeWindowId, rect: Option<PxRect>) -> Result<()> {
        let mut g = self.inner.lock();
        let Some(dock) = g.dock.as_mut() else { return Ok(()) };
        let logical = rect.and_then(|r| layout::input_rect(compat::rect_from_px(r), dock.scale));
        if dock.dodge_rect != logical {
            dock.dodge_rect = logical;
            dodge::sync(&mut g, &self.inner);
            drop(g);
            self.flush();
        }
        Ok(())
    }

    fn window_geometry(&self, window: NativeWindowId) -> Result<PxRect> {
        let g = self.inner.lock();
        let dock = g.dock.as_ref().filter(|d| d.id == window).ok_or_else(|| err_no_window(window))?;
        if dock.configured.is_none() {
            return Err(err_protocol("layer-surface pas encore configurée par le compositeur"));
        }
        let (r, scale) = g.dock_rect().ok_or_else(|| err_protocol("sortie du dock inconnue"))?;
        let theoretical = compat::px_from_rect(layout::to_physical(r, scale));
        Ok(compat::reported_geometry(dock.placed, dock.configured == Some(dock.requested), theoretical))
    }

    fn place_window(&self, window: NativeWindowId, rect: PxRect) -> Result<()> {
        let mut g = self.inner.lock();
        let sh = &mut *g;
        let (out_logical, scale) = {
            let dock = sh.dock.as_ref().filter(|d| d.id == window).ok_or_else(|| err_no_window(window))?;
            let out = sh.outputs.iter().find(|o| dock.output.as_ref() == Some(&o.wl)).or_else(|| sh.outputs.first()).ok_or_else(|| err_protocol("aucune sortie wl_output"))?;
            (out.logical, dock.scale)
        };
        let dock = dock_mut(sh, window)?;
        // Une layer-surface est ancrée à un bord et centrée par le compositeur sur l'axe parallèle :
        // seuls la taille et la distance au bord sont honorées ; x/y le long du bord le sont par centrage.
        let target = layout::to_logical(compat::rect_from_px(rect), scale);
        dock.requested = (target.w.max(1), target.h.max(1));
        dock.placed = Some(rect);
        dock.margin = layout::margin_for(out_logical, dock.edge, target);
        dock.layer.set_size(dock.requested.0 as u32, dock.requested.1 as u32);
        set_margin(dock);
        dock.layer.set_exclusive_zone(dock.zone());
        dock.layer.commit();
        dodge::sync(&mut g, &self.inner);
        drop(g);
        self.flush();
        Ok(())
    }

    fn reserve_space(&self, window: NativeWindowId, strut: Option<StrutReservation>) -> Result<()> {
        let screen = self.screen_info()?;
        let mut g = self.inner.lock();
        // `screen.monitors` suit l'ordre des sorties.
        let index = g.dock.as_ref().and_then(|d| g.outputs.iter().position(|o| d.output.as_ref() == Some(&o.wl))).unwrap_or(0);
        let monitor = screen.monitors.get(index).ok_or_else(|| err_protocol("aucune sortie wl_output"))?.rect;
        let dock = dock_mut(&mut g, window)?;
        // La surface est plus épaisse que le dock visible (magnification) : on réserve l'épaisseur demandée par l'UI.
        dock.reserve = strut.map(|s| compat::strut_thickness(&s, dock.edge, monitor, screen.size));
        dock.layer.set_exclusive_zone(dock.zone());
        dock.layer.commit();
        drop(g);
        self.flush();
        Ok(())
    }

    /// `region` : rectangles en pixels **physiques, locaux à la surface** (origine = coin haut-gauche du dock), comme pour
    /// `XShape` sous X11. Ils sont divisés par l'échelle effective de la surface (éventuellement fractionnaire) pour
    /// obtenir les coordonnées logiques de `wl_region.add`.
    fn set_input_region(&self, window: NativeWindowId, region: Option<&[PxRect]>) -> Result<()> {
        let mut g = self.inner.lock();
        let dock = dock_mut(&mut g, window)?;
        dock.input_region = region.map(<[PxRect]>::to_vec);
        apply_input_region(dock, &self.inner.compositor)?;
        dock.surface.commit();
        dodge::sync(&mut g, &self.inner);
        drop(g);
        self.flush();
        Ok(())
    }

    fn snapshot(&self) -> Result<DesktopSnapshot> {
        let g = self.inner.lock();
        Ok(shared::snapshot_of(&g, &self.inner.index))
    }

    fn start_event_stream(&self, tx: EventSender, wake: WakeFn) -> Result<()> {
        let mut g = self.inner.lock();
        // État initial immédiat ; ensuite le thread Wayland n'émet qu'en cas de changement (≈25 ms de coalescence).
        let snap = shared::snapshot_of(&g, &self.inner.index);
        tx.send(BackendEvent::Snapshot(snap.clone())).map_err(|_| err_protocol("récepteur d'événements fermé"))?;
        g.last_sent = Some(snap);
        g.stream = Some(Stream { tx, wake: wake.clone() });
        drop(g);
        wake();
        Ok(())
    }

    fn activate_window(&self, id: WindowId) -> Result<()> {
        let (handle, minimized, seat) = {
            let g = self.inner.lock();
            let t = g.toplevel(id.0).ok_or_else(|| err_no_window(id.0))?;
            (t.handle.clone(), t.current.minimized, g.seat.clone())
        };
        let seat = seat.ok_or_else(|| err_protocol("aucun wl_seat : activation impossible"))?;
        if minimized {
            handle.unset_minimized(); // « restaure aussi une fenêtre réduite »
        }
        handle.activate(&seat);
        self.flush();
        Ok(())
    }

    fn minimize_window(&self, id: WindowId) -> Result<()> {
        let handle = self.inner.lock().toplevel(id.0).ok_or_else(|| err_no_window(id.0))?.handle.clone();
        handle.set_minimized();
        self.flush();
        Ok(())
    }

    fn close_window(&self, id: WindowId) -> Result<()> {
        let handle = self.inner.lock().toplevel(id.0).ok_or_else(|| err_no_window(id.0))?.handle.clone();
        handle.close(); // fermeture « polie » : demande au client
        self.flush();
        Ok(())
    }

    /// Les protocoles standards n'exposent pas la pile Z : seul `dockcraft_dock_v1` v2 la mémorise (cf. `dodge`).
    fn stacking_order(&self) -> Result<Vec<WindowId>> {
        let order = dodge::save_stacking(self.inner.dodge_manager.as_ref());
        if !order.is_empty() {
            self.flush();
        }
        Ok(order)
    }

    fn restore_stacking(&self, order: &[WindowId]) -> Result<()> {
        if dodge::restore_stacking(self.inner.dodge_manager.as_ref(), order) {
            self.flush();
        }
        Ok(())
    }

    fn window_icon(&self, _: WindowId, _: u32) -> Result<Option<IconImage>> {
        // foreign-toplevel ne transporte pas d'icône (pas d'équivalent de _NET_WM_ICON) : l'UI résout
        // l'icône par `WindowInfo.app_id` → `.desktop` → thème.
        Ok(None)
    }

    /// Capture de la fenêtre par `ext-image-copy-capture-v1` (cf. `capture`) ; `Ok(None)` si le compositeur ne l'annonce pas ou si la
    /// fenêtre n'est pas capturable (réduite, refus, délai).
    fn window_thumbnail(&self, id: WindowId, max_w: u32, max_h: u32) -> Result<Option<IconImage>> {
        capture::thumbnail(&self.inner, id.0, max_w, max_h)
    }

    fn set_window_icon_geometry(&self, id: WindowId, dock_window: NativeWindowId, rect: PxRect) -> Result<()> {
        let mut g = self.inner.lock();
        let sh = &mut *g;
        let dock = sh.dock.as_ref().filter(|d| d.id == dock_window).ok_or_else(|| err_no_window(dock_window))?;
        let scale = dock.scale;
        let t = sh.toplevels.iter_mut().find(|t| t.id == id.0).ok_or_else(|| err_no_window(id.0))?;
        t.icon_rect = Some(rect);
        // Coordonnées locales à la surface du dock, en pixels logiques (contrat du protocole).
        let l = layout::to_logical(compat::rect_from_px(rect), scale);
        t.handle.set_rectangle(&dock.surface, l.x, l.y, l.w.max(0), l.h.max(0));
        drop(g);
        self.flush();
        Ok(())
    }
}
