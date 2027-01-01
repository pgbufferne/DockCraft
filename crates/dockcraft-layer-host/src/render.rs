//! Hôte de rendu multi-surfaces : un thread, un `Device` wgpu, **une seule `egui::Context` et un seul `Renderer`** pour
//! toutes les surfaces (le dock, ses popups, l'overlay du lanceur, la fenêtre de préférences).
//!
//! Les surfaces secondaires ne sont pas demandées à l'hôte : l'interface les ouvre comme sous X11 / Windows avec
//! `Context::show_viewport_immediate`, et l'hôte joue le rôle d'`eframe` (cf. `set_immediate_viewport_renderer`) : il crée la
//! surface Wayland qui convient au viewport ([`classify`]), exécute le callback de l'UI dans une passe egui imbriquée, puis
//! dessine le résultat. Un viewport que l'UI cesse d'appeler est fermé ; un viewport fermé par le compositeur (clic hors
//! d'un popup avec `grab`…) reçoit `ViewportEvent::Close` à son prochain appel, comme une fenêtre fermée par le gestionnaire
//! de fenêtres.
//!
//! Une `Context` partagée est indispensable : les textures d'icônes d'une `IconLoader` n'existent que dans la `Context` qui
//! les a chargées, et un `Renderer` ne connaît que les textures de la sienne.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ffi::c_void,
    ptr::NonNull,
    rc::Rc,
    sync::{
        Arc, OnceLock,
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

use dockcraft_platform::{
    WakeFn,
    wayland::{
        CursorIcon, HostButton, HostCursor, HostEvent, HostModifiers, PopupSpec, ToplevelSpec, buffer_size, close_surface, connection_lost, dock_rect, host_handles, open_overlay, open_popup,
        open_toplevel, set_surface_cursor,
    },
};
use egui::{ViewportId, ViewportIdPair};
use egui_wgpu::{
    Renderer, RendererOptions, ScreenDescriptor,
    wgpu::{self, CurrentSurfaceTexture},
};
use raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle, RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle};

use crate::{FrameInfo, GpuApi, HostError, Msg, keys::Xkb};

/// Cadence maximale des passes sans surface (dock en attente d'une sortie) : rien ne les cale sur un écran.
const DETACHED_FRAME: Duration = Duration::from_millis(100);

fn gpu<E: std::fmt::Display>(e: E) -> HostError {
    HostError::Gpu(e.to_string())
}

/// wgpu signale ses erreurs de validation par une panique (gestionnaire d'erreurs non capturées par défaut) : pour une
/// surface secondaire, elle ne doit fermer que cette surface, pas faire tomber tout le thread de rendu (donc le Dock).
fn guarded<T>(what: &str, f: impl FnOnce() -> T) -> Result<T, HostError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|_| gpu(format!("{what} : erreur wgpu (voir la panique journalisée ci-dessus)")))
}

/// Ce que partagent toutes les surfaces : instance, adaptateur, périphérique et file.
struct Gpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// Capacités de présentation (formats, modes alpha…), interrogées à la 1re surface puis réutilisées : toutes les
    /// surfaces partagent le même `wl_display`, et chaque interrogation coûte des allers-retours avec le compositeur.
    caps: OnceLock<wgpu::SurfaceCapabilities>,
}

/// Part GPU propre à une surface (le `Renderer` est partagé : cf. [`Rt`]).
struct SurfGpu {
    config: wgpu::SurfaceConfiguration,
    surface: wgpu::Surface<'static>,
}

/// `wl_display` du backend, en tant que `HasDisplayHandle` : wgpu 30 l'exige pour GLES sous Wayland (EGL en a besoin
/// pour créer le contexte), et l'interdit différent de celui passé à `create_surface`.
#[derive(Debug)]
struct WlDisplay(NonNull<c_void>);

// SAFETY : le `wl_display` du backend vit autant que le processus ; libwayland-client est thread-safe par construction
// (une `wl_display` est partageable, les files d'événements sont distinctes) et wgpu n'en fait qu'un usage en lecture.
unsafe impl Send for WlDisplay {}
unsafe impl Sync for WlDisplay {}

impl HasDisplayHandle for WlDisplay {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        // SAFETY : pointeur non nul et valide (voir ci-dessus) pendant toute la vie de `self`.
        Ok(unsafe { DisplayHandle::borrow_raw(RawDisplayHandle::Wayland(WaylandDisplayHandle::new(self.0))) })
    }
}

/// Backends wgpu compilés, dans l'ordre d'essai. Par défaut Vulkan d'abord : n'instancier que lui évite de charger libEGL + le
/// pilote GL de Mesa (≈ 28 Mio de RSS mesurés) quand Vulkan fonctionne ; GLES n'est qu'un repli. `api` change l'ordre
/// (l'autre backend reste en repli).
///
/// `DOCKCRAFT_WGPU_BACKEND=vulkan|gl` (diagnostic) n'essaie que ce backend, sans repli.
fn backend_order(api: GpuApi) -> Vec<wgpu::Backends> {
    let all = vec![
        #[cfg(feature = "vulkan")]
        wgpu::Backends::VULKAN,
        #[cfg(feature = "gles")]
        wgpu::Backends::GL,
    ];
    let forced = match std::env::var("DOCKCRAFT_WGPU_BACKEND").map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Ok("vulkan") => Some(wgpu::Backends::VULKAN),
        Ok("gl" | "gles") => Some(wgpu::Backends::GL),
        Ok(other) if !other.is_empty() => {
            tracing::warn!("DOCKCRAFT_WGPU_BACKEND={other} inconnu (vulkan ou gl) : ordre par défaut");
            None
        }
        _ => None,
    };
    order_backends(all, api, forced)
}

/// Cœur pur de [`backend_order`] : `forced` l'emporte et exclut tout repli ; sinon `api` passe en tête.
fn order_backends(all: Vec<wgpu::Backends>, api: GpuApi, forced: Option<wgpu::Backends>) -> Vec<wgpu::Backends> {
    if let Some(wanted) = forced {
        if all.contains(&wanted) {
            return vec![wanted];
        }
        tracing::warn!("backend {wanted:?} non compilé : ordre par défaut");
    }
    let preferred = match api {
        GpuApi::Auto => None,
        GpuApi::Vulkan => Some(wgpu::Backends::VULKAN),
        GpuApi::Gl => Some(wgpu::Backends::GL),
    };
    let mut order = all;
    if let Some(preferred) = preferred
        && let Some(i) = order.iter().position(|b| *b == preferred)
    {
        let backend = order.remove(i);
        order.insert(0, backend);
    }
    order
}

fn make_surface(instance: &wgpu::Instance, display: NonNull<c_void>, surface: NonNull<c_void>) -> Result<wgpu::Surface<'static>, HostError> {
    // SAFETY : les pointeurs appartiennent au backend Wayland, qui survit à l'hôte (même processus) ; une surface
    // secondaire reste valide jusqu'à `close_surface`, appelé seulement après la destruction de cette `wgpu::Surface`.
    unsafe {
        instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(RawDisplayHandle::Wayland(WaylandDisplayHandle::new(display))),
            raw_window_handle: RawWindowHandle::Wayland(WaylandWindowHandle::new(surface)),
        })
    }
    .map_err(gpu)
}

/// Crée l'instance, choisit l'adaptateur avec la 1re surface (Vulkan d'abord, GLES en repli) et ouvre le périphérique.
fn init_gpu(display: usize, surface: usize, api: GpuApi) -> Result<(Gpu, wgpu::Surface<'static>), HostError> {
    let display = NonNull::new(display as *mut c_void).ok_or_else(|| gpu("wl_display nul"))?;
    let surface_ptr = NonNull::new(surface as *mut c_void).ok_or_else(|| gpu("wl_surface nul"))?;
    let mut last_err = gpu("aucun backend wgpu compilé (features `vulkan` / `gles`)");

    for backends in backend_order(api) {
        let mut desc = wgpu::InstanceDescriptor::new_with_display_handle(Box::new(WlDisplay(display)));
        desc.backends = backends;
        let instance = wgpu::Instance::new(desc);
        let surf = match make_surface(&instance, display, surface_ptr) {
            Ok(s) => s,
            Err(e) => {
                last_err = e;
                continue;
            }
        };
        let adapter = match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower, // un dock ne doit pas réveiller le GPU discret
            compatible_surface: Some(&surf),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        })) {
            Ok(a) => a,
            Err(e) => {
                tracing::info!("backend {backends:?} indisponible : {e}");
                last_err = gpu(e);
                continue;
            }
        };
        tracing::info!("GPU: {:?}", adapter.get_info());
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            // Blocs d'allocation GPU plus petits : un dock n'a que quelques textures (effet non mesuré sur GPU réel).
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .map_err(gpu)?;
        return Ok((Gpu { instance, adapter, device, queue, caps: OnceLock::new() }, surf));
    }
    Err(last_err)
}

/// Configure une surface (format, alpha, présentation). `want` : format du `Renderer` partagé, que toute surface doit
/// reprendre (`None` pour la 1re surface, qui le fixe).
fn configure_surface(gpu_state: &Gpu, adapter_surface: wgpu::Surface<'static>, size_px: [u32; 2], main: bool, want: Option<wgpu::TextureFormat>) -> Result<(SurfGpu, wgpu::TextureFormat), HostError> {
    let caps_started = Instant::now();
    let cached = gpu_state.caps.get().is_some();
    let caps = gpu_state.caps.get_or_init(|| adapter_surface.get_capabilities(&gpu_state.adapter));
    tracing::debug!("configure_surface : capacités {} en {:?}", if cached { "en cache" } else { "interrogées" }, caps_started.elapsed());
    // egui écrit dans un framebuffer linéaire (non sRGB) en alpha prémultiplié.
    let format = match want {
        Some(f) if caps.formats.contains(&f) => f,
        Some(f) => return Err(gpu(format!("la surface ne propose pas le format {f:?} du Renderer partagé"))),
        None => caps.formats.iter().copied().find(|f| !f.is_srgb()).or(caps.formats.first().copied()).ok_or_else(|| gpu("aucun format de surface"))?,
    };
    let alpha_mode = [wgpu::CompositeAlphaMode::PreMultiplied, wgpu::CompositeAlphaMode::PostMultiplied]
        .into_iter()
        .find(|m| caps.alpha_modes.contains(m))
        .unwrap_or(caps.alpha_modes.first().copied().unwrap_or(wgpu::CompositeAlphaMode::Auto));
    if alpha_mode == wgpu::CompositeAlphaMode::Opaque {
        tracing::warn!("surface sans transparence : fond opaque");
    }
    let config = wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        color_space: wgpu::SurfaceColorSpace::Auto,
        width: size_px[0].max(1),
        height: size_px[1].max(1),
        present_mode: wgpu::PresentMode::Fifo, // calé sur les frame callbacks : pas de redessin inutile
        // Un popup ou une fenêtre de réglages n'a pas besoin de la profondeur du dock : moins d'images de swapchain à
        // allouer et à déclarer au compositeur (Mesa : un tampon dmabuf par image) à chaque ouverture.
        desired_maximum_frame_latency: if main { 2 } else { 1 },
        alpha_mode,
        view_formats: vec![],
    };
    let started = Instant::now();
    adapter_surface.configure(&gpu_state.device, &config);
    tracing::debug!("configure_surface : surface.configure {:?}", started.elapsed());
    Ok((SurfGpu { config, surface: adapter_surface }, format))
}

/// `egui::CursorIcon` → curseur Wayland (noms CSS / `cursor-icon`, donc `wp_cursor_shape_v1` ou thème xcursor).
fn cursor(c: egui::CursorIcon) -> HostCursor {
    use egui::CursorIcon as E;
    let i = match c {
        E::None => return HostCursor::Hidden,
        E::Default => CursorIcon::Default,
        E::ContextMenu => CursorIcon::ContextMenu,
        E::Help => CursorIcon::Help,
        E::PointingHand => CursorIcon::Pointer,
        E::Progress => CursorIcon::Progress,
        E::Wait => CursorIcon::Wait,
        E::Cell => CursorIcon::Cell,
        E::Crosshair => CursorIcon::Crosshair,
        E::Text => CursorIcon::Text,
        E::VerticalText => CursorIcon::VerticalText,
        E::Alias => CursorIcon::Alias,
        E::Copy => CursorIcon::Copy,
        E::Move => CursorIcon::Move,
        E::NoDrop => CursorIcon::NoDrop,
        E::NotAllowed => CursorIcon::NotAllowed,
        E::Grab => CursorIcon::Grab,
        E::Grabbing => CursorIcon::Grabbing,
        E::AllScroll => CursorIcon::AllScroll,
        E::ResizeHorizontal => CursorIcon::EwResize,
        E::ResizeNeSw => CursorIcon::NeswResize,
        E::ResizeNwSe => CursorIcon::NwseResize,
        E::ResizeVertical => CursorIcon::NsResize,
        E::ResizeEast => CursorIcon::EResize,
        E::ResizeSouthEast => CursorIcon::SeResize,
        E::ResizeSouth => CursorIcon::SResize,
        E::ResizeSouthWest => CursorIcon::SwResize,
        E::ResizeWest => CursorIcon::WResize,
        E::ResizeNorthWest => CursorIcon::NwResize,
        E::ResizeNorth => CursorIcon::NResize,
        E::ResizeNorthEast => CursorIcon::NeResize,
        E::ResizeColumn => CursorIcon::ColResize,
        E::ResizeRow => CursorIcon::RowResize,
        E::ZoomIn => CursorIcon::ZoomIn,
        E::ZoomOut => CursorIcon::ZoomOut,
    };
    HostCursor::Icon(i)
}

/// Modificateurs Wayland → egui (Linux : `command` = Ctrl, pas de `mac_cmd` ; Logo n'existe pas dans egui).
fn modifiers(m: HostModifiers) -> egui::Modifiers {
    egui::Modifiers { alt: m.alt, ctrl: m.ctrl, shift: m.shift, mac_cmd: false, command: m.ctrl }
}

fn button(b: HostButton) -> egui::PointerButton {
    match b {
        HostButton::Primary => egui::PointerButton::Primary,
        HostButton::Secondary => egui::PointerButton::Secondary,
        HostButton::Middle => egui::PointerButton::Middle,
        HostButton::Extra1 => egui::PointerButton::Extra1,
        HostButton::Extra2 => egui::PointerButton::Extra2,
    }
}

// ── surfaces ─────────────────────────────────────────────────────────────────────────────────

pub(crate) type UiFn = Box<dyn FnMut(&egui::Context, &FrameInfo) + Send>;

/// Le dock : seule surface connue au départ, créée par l'appelant (les pointeurs natifs ne sont pas `Send` : ils voyagent en `usize`).
pub(crate) struct Init {
    pub key: u64,
    pub display: usize,
    pub surface: usize,
    /// Sortie demandée (`HostOptions::output`), redemandée quand la surface est recréée.
    pub output: Option<String>,
    pub rx_host: Receiver<HostEvent>,
    pub ui: UiFn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Dock,
    Popup,
    Overlay,
    Toplevel,
}

/// Surface Wayland qui convient à un viewport egui.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// `xdg_popup` ; `grab` : un clic dehors le ferme.
    Popup { grab: bool },
    /// Layer-surface `overlay`, clavier exclusif (lanceur).
    Overlay,
    /// `xdg_toplevel` décoré (préférences).
    Toplevel,
}

/// Choisit la surface d'un viewport d'après son `ViewportBuilder` — ce que l'UI déclare déjà pour X11 :
/// * type de fenêtre menu / utilitaire / info-bulle → popup (sans `grab` pour une info-bulle ou l'aperçu `…-preview`, qui
///   suit le survol et ne prend pas le focus) ;
/// * fenêtre normale sans décoration → overlay (le lanceur) ;
/// * le reste → fenêtre `xdg_toplevel`.
pub(crate) fn classify(b: &egui::ViewportBuilder) -> Kind {
    use egui::X11WindowType as T;
    let app_id = b.app_id.as_deref().unwrap_or("");
    match b.window_type {
        Some(T::Tooltip) => Kind::Popup { grab: false },
        Some(T::PopupMenu | T::DropdownMenu | T::Menu | T::Utility) => Kind::Popup { grab: !app_id.ends_with("-preview") },
        _ if b.decorations == Some(false) => Kind::Overlay,
        _ => Kind::Toplevel,
    }
}

/// Côté du dock où l'UI a posé un popup (le dock est du côté opposé).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Above,
    Below,
    Left,
    Right,
}

/// Côté du dock où se trouve le popup voulu : l'axe où il s'en écarte le plus (distance entre centres, rapportée à la somme des
/// demi-tailles : ≥ 1 = sans recouvrement sur cet axe). L'UI pose toujours ses popups vers l'intérieur de l'écran.
fn popup_side(popup: egui::Rect, dock: egui::Rect) -> Side {
    let d = popup.center() - dock.center();
    let nx = d.x / ((dock.width() + popup.width()) / 2.0).max(1.0);
    let ny = d.y / ((dock.height() + popup.height()) / 2.0).max(1.0);
    match (ny.abs() >= nx.abs(), d.y < 0.0, d.x < 0.0) {
        (true, true, _) => Side::Above,
        (true, false, _) => Side::Below,
        (false, _, true) => Side::Left,
        (false, _, false) => Side::Right,
    }
}

/// Rectangle d'ancrage `(x, y, 1, 1)` d'un popup, **dans le repère de son parent** (le protocole l'exige à l'intérieur de la
/// géométrie du parent). `desired` : position voulue par l'UI (points, repère de l'écran) ; `parent_origin` / `parent_size` :
/// coin haut-gauche et taille du parent dans ce même repère.
/// * parent = dock : le compositeur colle le popup à l'ancre, du côté opposé au bord du dock, centré dans l'autre sens. On ancre
///   donc sur **l'arête du popup tournée vers le dock** (là où l'UI veut le poser : le bord extérieur du socle), pas sur le bord
///   de la surface du dock, qui dépasse du socle de toute la zone de magnification et des étiquettes ;
/// * parent = popup (cascade) : le popup s'ouvre à droite de son parent → on ancre sur son bord droit, à la hauteur voulue.
pub(crate) fn popup_anchor(desired: egui::Pos2, size: egui::Vec2, parent_origin: egui::Pos2, parent_size: egui::Vec2, parent_is_dock: bool) -> (i32, i32, u32, u32) {
    let rel = desired - parent_origin;
    let point = if parent_is_dock {
        let popup = egui::Rect::from_min_size(desired, size);
        let dock = egui::Rect::from_min_size(parent_origin, parent_size);
        match popup_side(popup, dock) {
            // Dock en bas : bord bas du popup = ancre « haut » du rectangle.
            Side::Above => egui::pos2(rel.x + size.x / 2.0, rel.y + size.y),
            // Dock en haut : bord haut du popup = ancre « bas » du rectangle (1 px au-dessus de l'arête voulue).
            Side::Below => egui::pos2(rel.x + size.x / 2.0, rel.y - 1.0),
            // Dock à droite : bord droit du popup = ancre « gauche » du rectangle.
            Side::Left => egui::pos2(rel.x + size.x, rel.y + size.y / 2.0),
            // Dock à gauche : bord gauche du popup = ancre « droite » du rectangle (1 px à gauche de l'arête voulue).
            Side::Right => egui::pos2(rel.x - 1.0, rel.y + size.y / 2.0),
        }
    } else {
        egui::pos2(rel.x, rel.y)
    };
    let x = point.x.round().clamp(0.0, (parent_size.x - 1.0).max(0.0)) as i32;
    let y = point.y.round().clamp(0.0, (parent_size.y - 1.0).max(0.0)) as i32;
    (x, y, 1, 1)
}

struct Surf {
    key: u64,
    viewport: ViewportId,
    role: Role,
    /// Ordre de création : un popup se détruit avant ceux qu'il porte (les plus récents d'abord).
    seq: u64,
    /// Popup avec `grab` (menu, pile) ; `false` : info-bulle ou aperçu, qui cède la place au popup suivant.
    grab: bool,
    display: usize,
    surface_ptr: usize,
    rx_host: Receiver<HostEvent>,
    gpu: Option<SurfGpu>,
    /// Taille logique demandée à l'ouverture, utilisée tant que le compositeur n'en a pas confirmé une.
    requested: egui::Vec2,
    /// Titre du viewport à l'ouverture : un popup qui en change montre autre chose, ailleurs (cf. `drop_stale_popup`).
    title: Option<String>,
    size_pts: egui::Vec2, // taille logique confirmée
    scale: f32,
    /// Popups : clé du parent (`None` = le dock) et position relative à lui, annoncée par le compositeur.
    parent_key: Option<u64>,
    placed: Option<(i32, i32)>,
    pointer: egui::Pos2,
    mods: egui::Modifiers,
    kb_focused: bool,
    events: Vec<egui::Event>,
    hovered: Vec<egui::HoveredFile>,
    dropped: Vec<egui::DroppedFileHandle>,
    repaint_at: Option<Instant>,
    dirty: bool,
    last_cursor: Option<HostCursor>,
    closed: bool,
    /// Fermée par le compositeur : l'UI doit l'apprendre (`ViewportEvent::Close`) au lieu de la voir rouverte.
    dismissed: bool,
    /// Dock : surface retirée par le compositeur, en attente d'une nouvelle. L'UI continue de tourner, sans dessin.
    lost: bool,
    /// Dock : `Reopen` reçu, recréation à faire une fois les popups détruits.
    reopen: bool,
    /// Création de la surface et 1re image présentée (mesure du délai d'affichage, journal `debug`).
    born: Instant,
    presented: bool,
}

/// Répétition de la touche maintenue (le compositeur ne la génère pas : c'est au client de le faire).
struct Repeat {
    key: u64,
    evdev: u32,
    next: Instant,
}

/// État commun à toutes les surfaces.
struct Rt {
    gpu: Option<Gpu>,
    /// API graphique préférée (cf. `GpuApi`), lue à la création du périphérique.
    api: GpuApi,
    /// `Renderer` unique, créé à la 1re surface avec son format.
    renderer: Option<Renderer>,
    format: Option<wgpu::TextureFormat>,
    xkb: Xkb,
    /// (débit Hz, délai ms) annoncés par le compositeur.
    repeat_cfg: (i32, i32),
    repeat: Option<Repeat>,
    /// Textures à libérer après une image réellement présentée (elles survivent à une image sautée).
    pending_free: Vec<egui::TextureId>,
    /// Vers la boucle : perte du périphérique GPU.
    tx: Sender<Msg>,
}

impl Surf {
    /// `native` : `wl_display` et `wl_surface` (pointeurs natifs en `usize`, car non `Send`).
    fn new(key: u64, viewport: ViewportId, role: Role, seq: u64, native: (usize, usize), rx_host: Receiver<HostEvent>, requested: egui::Vec2) -> Self {
        Self {
            key,
            viewport,
            role,
            seq,
            grab: false,
            display: native.0,
            surface_ptr: native.1,
            rx_host,
            gpu: None,
            requested,
            title: None,
            size_pts: egui::Vec2::ZERO,
            scale: 1.0,
            parent_key: None,
            placed: None,
            pointer: egui::Pos2::ZERO,
            mods: egui::Modifiers::NONE,
            kb_focused: false,
            events: Vec::new(),
            hovered: Vec::new(),
            dropped: Vec::new(),
            repaint_at: None,
            dirty: true,
            last_cursor: None,
            closed: false,
            dismissed: false,
            lost: false,
            reopen: false,
            born: Instant::now(),
            presented: false,
        }
    }

    /// `true` si la surface peut donner lieu à une passe egui.
    fn live(&self) -> bool {
        (self.gpu.is_some() || self.lost) && !self.closed
    }

    /// Le compositeur a retiré la surface du dock : la swapchain part tout de suite, la `wl_surface` sera remplacée.
    /// La taille est conservée pour que l'UI continue de traiter ses commandes (`--quit`…) en attendant.
    fn detach(&mut self) {
        self.gpu = None;
        self.lost = true;
        self.presented = false;
        self.last_cursor = None;
        self.kb_focused = false;
        self.hovered.clear();
        self.events.push(egui::Event::PointerGone);
    }

    /// Adopte la nouvelle `wl_surface` du dock ; la surface GPU sera créée à sa 1re `configure`.
    fn attach(&mut self, key: u64, native: (usize, usize)) {
        self.key = key;
        (self.display, self.surface_ptr) = native;
        self.lost = false;
        self.size_pts = egui::Vec2::ZERO;
        self.scale = 1.0;
        self.born = Instant::now();
    }

    fn due(&self) -> bool {
        self.repaint_at.is_some_and(|at| Instant::now() >= at)
    }

    fn request_repaint(&mut self, delay: Duration) {
        let delay = if self.lost { delay.max(DETACHED_FRAME) } else { delay };
        let at = Instant::now() + delay;
        self.repaint_at = Some(self.repaint_at.map_or(at, |cur| cur.min(at)));
    }

    /// Taille logique à donner à egui : celle du compositeur, sinon celle demandée.
    fn screen_size(&self) -> egui::Vec2 {
        if self.size_pts.x >= 1.0 && self.size_pts.y >= 1.0 { self.size_pts } else { self.requested }
    }

    fn viewport_info(&self, events: Vec<egui::ViewportEvent>) -> egui::ViewportInfo {
        let size = self.screen_size();
        egui::ViewportInfo {
            events,
            native_pixels_per_point: Some(self.scale),
            inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            // Un dock et ses popups n'ont pas de focus clavier à eux ; le lanceur et les préférences, si.
            focused: Some(matches!(self.role, Role::Dock | Role::Popup) || self.kb_focused),
            ..Default::default()
        }
    }

    /// Crée la surface wgpu à la 1re `configure` (attacher un buffer avant est une erreur de protocole), puis la redimensionne.
    fn configure(&mut self, rt: &mut Rt, size: (u32, u32), scale: f32) -> Result<(), HostError> {
        let (w, h, s) = (size.0 as f32, size.1 as f32, scale.max(1.0));
        if self.size_pts == egui::vec2(w, h) && self.scale == s && self.gpu.is_some() {
            return Ok(());
        }
        self.size_pts = egui::vec2(w, h);
        self.scale = s;
        // Même arrondi que le backend (`wp_viewport` : taille logique entière ; buffer = round(logique × échelle)).
        let (bw, bh) = buffer_size(size, s);
        match self.gpu.as_mut() {
            Some(g) => {
                g.config.width = bw.max(1);
                g.config.height = bh.max(1);
                if let Some(shared) = &rt.gpu {
                    guarded("reconfiguration de la surface", || g.surface.configure(&shared.device, &g.config))?;
                }
            }
            None => {
                let gpu_started = Instant::now();
                let (display, surface) = (self.display, self.surface_ptr);
                let surf = match rt.gpu.as_ref() {
                    Some(shared) => make_surface(
                        &shared.instance,
                        NonNull::new(display as *mut c_void).ok_or_else(|| gpu("wl_display nul"))?,
                        NonNull::new(surface as *mut c_void).ok_or_else(|| gpu("wl_surface nul"))?,
                    )?,
                    None => {
                        let (g, surf) = init_gpu(display, surface, rt.api)?;
                        let tx = rt.tx.clone();
                        g.device.set_device_lost_callback(move |reason, message| {
                            if reason != wgpu::DeviceLostReason::Destroyed {
                                let _ = tx.send(Msg::Fatal(format!("périphérique GPU perdu : {message}")));
                            }
                        });
                        rt.gpu = Some(g);
                        surf
                    }
                };
                let shared = rt.gpu.as_ref().expect("gpu initialisé");
                let main = self.role == Role::Dock;
                let want = rt.format;
                let (surf_gpu, format) = guarded("configuration de la surface", || configure_surface(shared, surf, [bw, bh], main, want))??;
                if rt.renderer.is_none() {
                    let renderer_started = Instant::now();
                    rt.renderer = Some(Renderer::new(&shared.device, format, RendererOptions::default()));
                    rt.format = Some(format);
                    tracing::debug!("Renderer partagé créé en {:?}", renderer_started.elapsed());
                }
                self.gpu = Some(surf_gpu);
                tracing::debug!("surface {}: 1re configure après {:?}, surface GPU créée en {:?}", self.key, self.born.elapsed(), gpu_started.elapsed());
            }
        }
        self.dirty = true;
        Ok(())
    }

    /// Vide le canal du backend vers l'état egui de la surface.
    fn drain(&mut self, rt: &mut Rt) -> Result<(), HostError> {
        while let Ok(ev) = self.rx_host.try_recv() {
            match ev {
                // Une `configure` restée en file pour une surface déjà retirée est ignorée.
                HostEvent::Configure { .. } if self.lost => {}
                HostEvent::Configure { size, scale } => self.configure(rt, size, scale)?,
                HostEvent::Placed { x, y } => self.placed = Some((x, y)),
                HostEvent::PointerMoved { x, y } => {
                    self.pointer = egui::pos2(x, y);
                    self.events.push(egui::Event::PointerMoved(self.pointer));
                }
                HostEvent::PointerLeft => self.events.push(egui::Event::PointerGone),
                HostEvent::Button { pressed, button: b } => self.events.push(egui::Event::PointerButton { pos: self.pointer, button: button(b), pressed, modifiers: self.mods }),
                HostEvent::Scroll { dx, dy } => self.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(dx, dy),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: self.mods,
                }),
                // Repli sans keymap (dock en `OnDemand` avant le 1er `enter`) : masques conventionnels.
                HostEvent::Modifiers(m) if !rt.xkb.has_state() => {
                    self.mods = modifiers(m);
                    self.events.push(egui::Event::ModifiersChanged(self.mods));
                }
                HostEvent::Modifiers(_) => {}
                // Rejoué à chaque entrée du focus clavier : c'est notre « focus gagné ».
                HostEvent::KeyboardKeymap { generation, text } => {
                    rt.xkb.set_keymap(generation, &text);
                    self.kb_focused = true;
                }
                HostEvent::KeyboardModifiers { depressed, latched, locked, group } => {
                    rt.xkb.update_mask(depressed, latched, locked, group);
                    let m = rt.xkb.modifiers();
                    if m != self.mods {
                        self.mods = m;
                        self.events.push(egui::Event::ModifiersChanged(m));
                    }
                }
                HostEvent::KeyboardRepeat { rate, delay } => rt.repeat_cfg = (rate, delay),
                HostEvent::Key { keycode, pressed } => {
                    self.events.extend(rt.xkb.key_events(keycode, pressed, false));
                    let (rate, delay) = rt.repeat_cfg;
                    if pressed && rate > 0 && rt.xkb.repeats(keycode) {
                        rt.repeat = Some(Repeat { key: self.key, evdev: keycode, next: Instant::now() + Duration::from_millis(delay.max(0) as u64) });
                    } else if !pressed && rt.repeat.as_ref().is_some_and(|r| r.key == self.key && r.evdev == keycode) {
                        rt.repeat = None;
                    }
                }
                HostEvent::KeyboardLeft => {
                    self.kb_focused = false;
                    if rt.repeat.as_ref().is_some_and(|r| r.key == self.key) {
                        rt.repeat = None;
                    }
                    if self.mods != egui::Modifiers::NONE {
                        self.mods = egui::Modifiers::NONE;
                        self.events.push(egui::Event::ModifiersChanged(self.mods));
                    }
                }
                // Glisser-déposer : egui n'a pas d'événement dédié, il lit `raw.hovered_files` / `raw.dropped_files`.
                // La position passe par un `PointerMoved` : `ctx.input(|i| i.pointer.hover_pos())` donne l'endroit du dépôt.
                HostEvent::DragHover { x, y } => {
                    self.pointer = egui::pos2(x, y);
                    self.events.push(egui::Event::PointerMoved(self.pointer));
                    self.hovered = vec![egui::HoveredFile { path: None, mime: dockcraft_uri_mime() }];
                }
                HostEvent::DragLeft => self.hovered.clear(),
                HostEvent::Drop { x, y, paths } => {
                    self.pointer = egui::pos2(x, y);
                    self.events.push(egui::Event::PointerMoved(self.pointer));
                    self.hovered.clear();
                    self.dropped = paths.into_iter().map(|p| Arc::new(NativeFile(p)) as egui::DroppedFileHandle).collect();
                }
                HostEvent::Closed if self.role == Role::Dock => {
                    if rt.repeat.as_ref().is_some_and(|r| r.key == self.key) {
                        rt.repeat = None;
                    }
                    self.detach();
                }
                HostEvent::Closed => {
                    self.closed = true;
                    self.dismissed = true;
                }
                HostEvent::Reopen => self.reopen = self.lost,
                HostEvent::Disconnected => return Err(HostError::Disconnected),
            }
            self.dirty = true;
        }
        Ok(())
    }

    /// Libère la surface : GPU d'abord (la swapchain ne doit pas survivre à la `wl_surface`), puis objets Wayland.
    fn finish(mut self) {
        self.gpu = None;
        if self.role != Role::Dock {
            close_surface(self.key);
        }
    }
}

// ── hôte ─────────────────────────────────────────────────────────────────────────────────────

/// Viewport différé (`show_viewport_deferred`, ex. les préférences) : egui ne l'exécute pas dans la passe du parent, il fournit
/// son callback et c'est à l'hôte de l'appeler, indépendamment, tant que le parent continue de le montrer.
struct Deferred {
    builder: egui::ViewportBuilder,
    callback: Arc<egui::DeferredViewportUiCallback>,
}

/// Tout l'état de l'hôte. Partagé (`Rc<RefCell<_>>`) avec le renderer de viewports immédiats, que l'UI appelle **pendant**
/// la passe egui du dock : on ne garde donc jamais un emprunt pendant `Context::run_ui` (cf. `run_frame`).
struct Host {
    ctx: egui::Context,
    rt: Rt,
    surfs: Vec<Surf>,
    /// Sortie voulue pour le dock.
    output: Option<String>,
    /// Callback du dock, rendu à sa place après chaque passe (il est « prêté » à `run_ui`).
    main_ui: Option<UiFn>,
    start: Instant,
    tx_self: Sender<Msg>,
    seq: u64,
    /// Viewports montrés pendant la passe du dock en cours : les autres surfaces secondaires sont fermées à sa fin.
    shown: HashSet<ViewportId>,
    /// Viewports fermés par le compositeur : leur prochain appel reçoit `ViewportEvent::Close` (et ne rouvre rien).
    dismissed: HashSet<ViewportId>,
    /// Viewports différés montrés par la dernière passe du dock.
    deferred: HashMap<ViewportId, Deferred>,
    /// Le dock devait-il être redessiné avant la passe en cours ? (sinon la passe ne sert qu'à piloter ses viewports)
    root_paint: bool,
}

impl Host {
    fn new(first: Init, tx_self: Sender<Msg>, api: GpuApi) -> Self {
        let ctx = egui::Context::default();
        // Sans cela, `show_viewport_immediate` incruste le viewport dans la surface du dock (donc rogné).
        ctx.set_embed_viewports(false);
        let rt = Rt { gpu: None, api, renderer: None, format: None, xkb: Xkb::new(), repeat_cfg: (0, 0), repeat: None, pending_free: Vec::new(), tx: tx_self.clone() };
        let mut main = Surf::new(first.key, ViewportId::ROOT, Role::Dock, 0, (first.display, first.surface), first.rx_host, egui::Vec2::ZERO);
        main.repaint_at = Some(Instant::now());
        Self {
            ctx,
            rt,
            surfs: vec![main],
            output: first.output,
            main_ui: Some(first.ui),
            start: Instant::now(),
            tx_self,
            seq: 0,
            shown: HashSet::new(),
            dismissed: HashSet::new(),
            deferred: HashMap::new(),
            root_paint: true,
        }
    }

    fn main_index(&self) -> Option<usize> {
        self.surfs.iter().position(|s| s.role == Role::Dock)
    }

    /// Prochaine échéance : redessin demandé par une surface prête ou répétition de touche.
    fn next_deadline(&self) -> Option<Instant> {
        self.surfs.iter().filter(|s| s.live()).filter_map(|s| s.repaint_at).chain(self.rt.repeat.as_ref().map(|r| r.next)).min()
    }

    /// Une passe du dock est-elle nécessaire ? Les viewports sont pilotés par l'UI du dock : un événement sur un popup
    /// passe donc aussi par elle.
    fn needs_frame(&self) -> bool {
        self.surfs.iter().any(|s| s.live() && (s.dirty || s.due()))
    }

    fn request_repaint(&mut self, viewport: ViewportId, delay: Duration) {
        if let Some(s) = self.surfs.iter_mut().find(|s| s.viewport == viewport) {
            s.request_repaint(delay);
        }
    }

    /// Répétition de touche : on injecte un appui « répété » dans la surface qui a le focus.
    fn inject_key_repeat(&mut self) {
        let Some(r) = self.rt.repeat.as_mut().filter(|r| Instant::now() >= r.next) else { return };
        let interval = Duration::from_secs_f64(1.0 / self.rt.repeat_cfg.0.max(1) as f64);
        r.next = Instant::now() + interval;
        let (key, evdev) = (r.key, r.evdev);
        if let Some(s) = self.surfs.iter_mut().find(|s| s.key == key) {
            s.events.extend(self.rt.xkb.key_events(evdev, true, true));
            s.dirty = true;
        }
    }

    /// Après le retrait de la surface du dock : ferme les popups qu'elle portait, puis la recrée dès que le backend le
    /// propose. Les popups doivent être détruits avant leur parent.
    fn recover_dock(&mut self) {
        let Some(i) = self.main_index().filter(|&i| self.surfs[i].lost) else { return };
        let mut popups = false;
        for s in &mut self.surfs {
            if s.role == Role::Popup && !s.closed {
                s.closed = true;
                self.dismissed.insert(s.viewport);
                popups = true;
            }
        }
        if popups {
            self.surfs[i].dirty = true;
            self.reap();
        }
        let Some(i) = self.main_index().filter(|&i| std::mem::take(&mut self.surfs[i].reopen)) else { return };
        match host_handles(self.output.as_deref()) {
            Ok(h) => {
                self.surfs[i].attach(h.native_window_id(), (h.display.as_ptr() as usize, h.surface.as_ptr() as usize));
                tracing::info!("surface du dock recréée");
            }
            // La sortie vient de repartir : le backend reproposera à la prochaine.
            Err(e) => tracing::info!("surface du dock en attente : {e}"),
        }
    }

    /// Vide les canaux du backend. Une erreur sur le dock arrête l'hôte ; sur une autre surface, elle la ferme.
    fn drain_all(&mut self) -> Result<(), HostError> {
        let mut learned = false;
        for s in &mut self.surfs {
            if let Err(e) = s.drain(&mut self.rt) {
                if s.role == Role::Dock {
                    return Err(e);
                }
                tracing::error!("surface {} fermée (erreur de rendu) : {e}", s.key);
                s.closed = true;
                s.dismissed = true;
            }
            if s.dismissed && s.role != Role::Dock {
                s.dismissed = false;
                self.dismissed.insert(s.viewport);
                learned = true;
            }
        }
        // L'UI apprend la fermeture à son prochain appel : il faut donc une passe du dock.
        if learned && let Some(i) = self.main_index() {
            self.surfs[i].dirty = true;
        }
        Ok(())
    }

    /// Les popups forment une pile : fermer l'un d'eux impose de fermer d'abord tous ceux posés au-dessus. Ceux que
    /// l'UI montre encore sont rouverts à la passe suivante.
    fn close_popups_above_closed(&mut self) {
        let Some(lowest) = self.surfs.iter().filter(|s| s.role == Role::Popup && s.closed).map(|s| s.seq).min() else { return };
        let mut cascaded = false;
        for s in &mut self.surfs {
            if s.role == Role::Popup && s.seq > lowest && !s.closed {
                s.closed = true;
                cascaded = true;
            }
        }
        if cascaded && let Some(i) = self.main_index() {
            self.surfs[i].request_repaint(Duration::ZERO);
        }
    }

    /// Avant d'ouvrir un popup : retire les info-bulles, les aperçus et les popups déjà fermés mais pas encore détruits,
    /// pour que la pile de l'hôte soit celle du backend.
    fn clear_stale_popups(&mut self) {
        for s in &mut self.surfs {
            if s.role == Role::Popup && !s.grab {
                s.closed = true;
            }
        }
        self.close_popups_above_closed();
        let (mut closed, alive): (Vec<_>, Vec<_>) = std::mem::take(&mut self.surfs).into_iter().partition(|s| s.role == Role::Popup && s.closed);
        self.surfs = alive;
        closed.sort_by_key(|s| std::cmp::Reverse(s.seq));
        for s in closed {
            s.finish();
        }
    }

    /// Détruit les surfaces fermées (par le compositeur, par l'UI ou sur erreur), les plus récentes d'abord. `true` si c'est le dock.
    fn reap(&mut self) -> bool {
        self.close_popups_above_closed();
        let (mut closed, alive): (Vec<_>, Vec<_>) = std::mem::take(&mut self.surfs).into_iter().partition(|s| s.closed);
        self.surfs = alive;
        let main_closed = closed.iter().any(|s| s.role == Role::Dock);
        closed.sort_by_key(|s| std::cmp::Reverse(s.seq));
        for s in closed {
            s.finish();
        }
        main_closed
    }

    /// Arrêt : les surfaces secondaires d'abord (les plus récentes en premier), puis le dock, puis le GPU.
    fn shutdown(&mut self) {
        self.main_ui = None;
        let mut surfs = std::mem::take(&mut self.surfs);
        surfs.sort_by_key(|s| std::cmp::Reverse(s.seq));
        // Connexion perdue : les pilotes peuvent planter en détruisant une swapchain orpheline. Le processus va
        // s'arrêter, le noyau et le système reprennent tout.
        let abandon = connection_lost();
        for mut s in surfs {
            if abandon {
                std::mem::forget(s.gpu.take());
            }
            s.finish();
        }
        if abandon {
            std::mem::forget(self.rt.renderer.take());
            std::mem::forget(self.rt.gpu.take());
        }
        self.rt.renderer = None;
        self.rt.gpu = None;
    }

    fn viewport_infos(&self) -> egui::ViewportIdMap<egui::ViewportInfo> {
        self.surfs.iter().map(|s| (s.viewport, s.viewport_info(Vec::new()))).collect()
    }

    /// Entrée de la passe du dock, ou `None` tant que sa surface n'est pas prête (pas d'image avant la 1re `configure`).
    fn prepare_root(&mut self) -> Option<(egui::Context, egui::RawInput, UiFn, FrameInfo)> {
        let idx = self.main_index()?;
        let ready = {
            let m = &self.surfs[idx];
            (m.gpu.is_some() || m.lost) && m.size_pts.x >= 1.0 && m.size_pts.y >= 1.0 && self.rt.renderer.is_some()
        };
        if !ready {
            return None;
        }
        let ui = self.main_ui.take()?;
        self.shown.clear();
        let viewports = self.viewport_infos();
        let time = self.start.elapsed().as_secs_f64();
        let m = &mut self.surfs[idx];
        self.root_paint = !m.lost && (m.dirty || m.due());
        m.dirty = false;
        m.repaint_at = None;
        let raw = egui::RawInput {
            viewport_id: ViewportId::ROOT,
            viewports,
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, m.size_pts)),
            time: Some(time),
            events: std::mem::take(&mut m.events),
            hovered_files: m.hovered.clone(),
            dropped_files: std::mem::take(&mut m.dropped),
            focused: true,
            ..Default::default()
        };
        let info = FrameInfo { size_points: m.size_pts, pixels_per_point: m.scale };
        Some((self.ctx.clone(), raw, ui, info))
    }

    /// Entrée de la passe d'un viewport immédiat ; crée sa surface au besoin. Renvoie aussi s'il faut le dessiner.
    fn prepare_child(&mut self, id: ViewportId, builder: &egui::ViewportBuilder) -> (egui::RawInput, bool) {
        self.shown.insert(id);
        self.drop_stale_popup(id, builder);
        let time = self.start.elapsed().as_secs_f64();
        let mut idx = self.surfs.iter().position(|s| s.viewport == id && !s.closed);
        let mut close = false;
        if idx.is_none() {
            if self.dismissed.remove(&id) {
                close = true;
            } else {
                match self.open_child(id, builder) {
                    Ok(()) => idx = Some(self.surfs.len() - 1),
                    Err(e) => {
                        tracing::warn!("viewport {id:?} ({:?}): ouverture impossible : {e}", builder.app_id);
                        close = true;
                    }
                }
            }
        }
        let Some(i) = idx.filter(|_| !close) else {
            // Fermé par le compositeur (ou impossible à ouvrir) : l'UI reçoit la demande de fermeture, comme d'un WM.
            let size = builder.inner_size.unwrap_or(egui::vec2(320.0, 240.0));
            let info = egui::ViewportInfo { events: vec![egui::ViewportEvent::Close], native_pixels_per_point: Some(1.0), focused: Some(false), ..Default::default() };
            let raw = egui::RawInput {
                viewport_id: id,
                viewports: std::iter::once((id, info)).collect(),
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                time: Some(time),
                ..Default::default()
            };
            return (raw, false);
        };
        let viewports = self.viewport_infos();
        let s = &mut self.surfs[i];
        // Le contenu d'un popup est commandé par le dock (l'aperçu suit le survol) : quand le dock se redessine, le popup
        // aussi, même s'il n'a reçu aucun événement. Au repos, ni l'un ni l'autre.
        let follows_dock = s.role == Role::Popup && self.root_paint;
        let paint = s.gpu.is_some() && (s.dirty || s.due() || !s.presented || follows_dock);
        s.dirty = false;
        s.repaint_at = None;
        let raw = egui::RawInput {
            viewport_id: id,
            viewports,
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, s.screen_size())),
            time: Some(time),
            events: std::mem::take(&mut s.events),
            hovered_files: s.hovered.clone(),
            dropped_files: std::mem::take(&mut s.dropped),
            focused: matches!(s.role, Role::Popup) || s.kb_focused,
            ..Default::default()
        };
        (raw, paint)
    }

    /// Une surface Wayland garde la taille et la place de son ouverture. Quand l'UI change la taille ou le titre d'un popup
    /// sans `grab` (aperçu, info-bulle), on le détruit pour qu'il soit rouvert tel que demandé, sans que l'UI voie de
    /// fermeture. Un popup à `grab` (menu) est laissé en place : le rouvrir exigerait un nouveau clic.
    fn drop_stale_popup(&mut self, id: ViewportId, b: &egui::ViewportBuilder) {
        if classify(b) != (Kind::Popup { grab: false }) {
            return;
        }
        let size = b.inner_size.unwrap_or(egui::vec2(320.0, 240.0));
        let Some(i) = self.surfs.iter().position(|s| s.viewport == id && !s.closed && (s.requested != size || s.title != b.title)) else { return };
        // Un popup qui en porte un autre ne peut pas être détruit avant lui.
        let key = self.surfs[i].key;
        if !self.surfs.iter().any(|s| s.parent_key == Some(key) && !s.closed) {
            self.surfs.remove(i).finish();
        }
    }

    /// Géométrie absolue (points) d'un parent de popup : le dock (`None`) ou un autre popup (sa position annoncée par le compositeur).
    fn parent_geometry(&self, key: Option<u64>) -> Option<(egui::Pos2, egui::Vec2)> {
        match key {
            None => dock_rect().map(|(x, y, w, h)| (egui::pos2(x as f32, y as f32), egui::vec2(w as f32, h as f32))).or_else(|| {
                let m = &self.surfs[self.main_index()?];
                Some((egui::Pos2::ZERO, m.screen_size()))
            }),
            Some(k) => {
                let s = self.surfs.iter().find(|s| s.key == k)?;
                let (px, py) = s.placed?;
                let (origin, _) = self.parent_geometry(s.parent_key)?;
                Some((origin + egui::vec2(px as f32, py as f32), s.screen_size()))
            }
        }
    }

    /// Ouvre la surface Wayland d'un nouveau viewport (cf. [`classify`]).
    fn open_child(&mut self, id: ViewportId, b: &egui::ViewportBuilder) -> Result<(), HostError> {
        let size = b.inner_size.unwrap_or(egui::vec2(320.0, 240.0));
        let size_px = (size.x.round().max(1.0) as u32, size.y.round().max(1.0) as u32);
        let (tx, rx) = mpsc::channel::<HostEvent>();
        let wake: WakeFn = {
            let tx_self = self.tx_self.clone();
            Arc::new(move || {
                let _ = tx_self.send(Msg::Wake);
            })
        };
        let kind = classify(b);
        let (handles, role, parent_key) = match kind {
            Kind::Popup { grab } => {
                if self.main_index().is_some_and(|i| self.surfs[i].lost) {
                    return Err(gpu("pas de popup tant que le dock attend une sortie"));
                }
                self.clear_stale_popups();
                // Un popup se pose sur le popup le plus récent encore ouvert (cascade des sous-menus), sinon sur le dock.
                let parent_key = self.surfs.iter().filter(|s| s.role == Role::Popup && !s.closed).max_by_key(|s| s.seq).map(|s| s.key);
                let (origin, parent_size) = self.parent_geometry(parent_key).ok_or_else(|| gpu("position du parent du popup encore inconnue"))?;
                let desired = b.position.unwrap_or(origin);
                let spec = PopupSpec { anchor_rect: popup_anchor(desired, size, origin, parent_size, parent_key.is_none()), size: size_px, grab, parent: parent_key };
                (open_popup(spec, tx, wake)?, Role::Popup, parent_key)
            }
            Kind::Overlay => (open_overlay(None, b.inner_size.map(|_| size_px), tx, wake)?, Role::Overlay, None),
            Kind::Toplevel => {
                let spec = ToplevelSpec { title: b.title.clone().unwrap_or_else(|| "DockCraft".into()), app_id: b.app_id.clone().unwrap_or_else(|| "dockcraft".into()), size: size_px };
                (open_toplevel(&spec, tx, wake)?, Role::Toplevel, None)
            }
        };
        self.seq += 1;
        let mut s = Surf::new(handles.native_window_id(), id, role, self.seq, (handles.display.as_ptr() as usize, handles.surface.as_ptr() as usize), rx, size);
        s.parent_key = parent_key;
        s.title = b.title.clone();
        s.grab = matches!(kind, Kind::Popup { grab: true });
        self.surfs.push(s);
        Ok(())
    }

    /// Sortie d'une passe egui (dock ou viewport) : textures, commandes, curseur, puis dessin.
    fn finish_pass(&mut self, id: ViewportId, mut out: egui::FullOutput, paint: bool) -> Result<(), HostError> {
        // egui ≥ 0.37 : `TexturesDelta` panique au `Drop` (debug) si ses deltas n'ont pas été consommés → on les prend,
        // même si rien n'est dessiné. Les libérations attendent une image réellement présentée.
        let sets = std::mem::take(&mut out.textures_delta.set);
        if let (Some(shared), Some(renderer)) = (self.rt.gpu.as_ref(), self.rt.renderer.as_mut()) {
            for (tid, deltas) in sets {
                for delta in deltas {
                    renderer.update_texture(&shared.device, &shared.queue, tid, &delta);
                }
            }
        }
        self.rt.pending_free.extend(std::mem::take(&mut out.textures_delta.free));

        for (vid, vo) in &out.viewport_output {
            if vo.commands.iter().any(|c| matches!(c, egui::ViewportCommand::Close))
                && let Some(s) = self.surfs.iter_mut().find(|s| s.viewport == *vid && s.role != Role::Dock)
            {
                s.closed = true;
            }
        }
        if id == ViewportId::ROOT {
            // Les viewports différés montrés par cette passe (ceux que le parent cesse de montrer disparaissent ici, donc
            // leur surface est fermée par `close_unshown`).
            self.deferred.clear();
            for (vid, vo) in &out.viewport_output {
                if vo.class == egui::ViewportClass::Deferred
                    && let Some(callback) = &vo.viewport_ui_cb
                {
                    self.deferred.insert(*vid, Deferred { builder: vo.builder.clone(), callback: Arc::clone(callback) });
                    self.shown.insert(*vid);
                }
            }
        }
        let Some(idx) = self.surfs.iter().position(|s| s.viewport == id) else { return Ok(()) };
        if let Some(v) = out.viewport_output.get(&id)
            && v.repaint_delay != Duration::MAX
        {
            self.surfs[idx].request_repaint(v.repaint_delay);
        }
        // Curseur : egui le recalcule à chaque passe d'après ce qui est survolé ; on ne signale que les changements
        // (le backend mémorise le dernier choix par surface et le rejoue à chaque entrée du pointeur).
        let wanted = cursor(out.platform_output.cursor_icon);
        if self.surfs[idx].last_cursor != Some(wanted) {
            set_surface_cursor(self.surfs[idx].key, wanted);
            self.surfs[idx].last_cursor = Some(wanted);
        }
        if paint {
            let jobs = self.ctx.tessellate(out.shapes, out.pixels_per_point);
            self.paint(idx, &jobs, out.pixels_per_point)?;
        }
        Ok(())
    }

    /// Dessine et présente une image de la surface `idx` avec le `Renderer` partagé.
    fn paint(&mut self, idx: usize, jobs: &[egui::ClippedPrimitive], ppp: f32) -> Result<(), HostError> {
        let Rt { gpu: shared, renderer, pending_free, .. } = &mut self.rt;
        let (Some(shared), Some(renderer)) = (shared.as_ref(), renderer.as_mut()) else { return Ok(()) };
        let s = &mut self.surfs[idx];
        let Some(g) = s.gpu.as_mut() else { return Ok(()) };
        // Dessiner sur une connexion morte fait échouer (voire planter) les pilotes.
        if connection_lost() {
            return Err(HostError::Disconnected);
        }
        let frame_started = Instant::now();

        // wgpu 30 : get_current_texture retourne un enum CurrentSurfaceTexture, plus un Result.
        let acquire_started = Instant::now();
        let frame = match g.surface.get_current_texture() {
            CurrentSurfaceTexture::Success(f) => f,
            CurrentSurfaceTexture::Suboptimal(f) => {
                // Utilisable mais ne correspond plus à la surface : reconfigure pour la suite.
                guarded("reconfiguration de la surface", || g.surface.configure(&shared.device, &g.config))?;
                f
            }
            CurrentSurfaceTexture::Outdated | CurrentSurfaceTexture::Lost => {
                guarded("reconfiguration de la surface", || g.surface.configure(&shared.device, &g.config))?;
                s.dirty = true;
                return Ok(());
            }
            CurrentSurfaceTexture::Timeout | CurrentSurfaceTexture::Occluded => {
                tracing::debug!("surface {}: get_current_texture sans image après {:?} (timeout ou surface masquée)", s.key, acquire_started.elapsed());
                s.dirty = true;
                return Ok(());
            }
            CurrentSurfaceTexture::Validation => return Err(gpu("validation error sur get_current_texture")),
        };
        let acquire = acquire_started.elapsed();
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let screen = ScreenDescriptor { size_in_pixels: [g.config.width, g.config.height], pixels_per_point: ppp };
        let mut encoder = shared.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("dockcraft-host") });
        let extra = renderer.update_buffers(&shared.device, &shared.queue, &mut encoder, jobs, &screen);
        {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("dockcraft-host"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            renderer.render(&mut pass, jobs, &screen);
        }
        shared.queue.submit(extra.into_iter().chain(std::iter::once(encoder.finish())));
        let present_started = Instant::now();
        shared.queue.present(frame);
        if frame_started.elapsed() > Duration::from_millis(100) {
            tracing::debug!("surface {}: image lente {:?} (get_current_texture {acquire:?}, présentation {:?})", s.key, frame_started.elapsed(), present_started.elapsed());
        }
        if !std::mem::replace(&mut s.presented, true) {
            tracing::debug!("surface {}: 1re image présentée {:?} après son ouverture", s.key, s.born.elapsed());
        }
        for id in pending_free.drain(..) {
            renderer.free_texture(&id);
        }
        Ok(())
    }

    /// Un viewport différé a-t-il besoin d'une passe ? (surface à créer ou fermée par le compositeur, événement, redessin demandé)
    fn deferred_wants_pass(&self, id: ViewportId) -> bool {
        match self.surfs.iter().find(|s| s.viewport == id && !s.closed) {
            None => true,
            Some(s) => s.dirty || s.due() || !s.presented || !s.events.is_empty(),
        }
    }

    /// Ferme les surfaces secondaires que l'UI n'a pas montrées pendant la passe du dock qui vient de finir.
    fn close_unshown(&mut self) {
        let shown = &self.shown;
        for s in &mut self.surfs {
            if s.role != Role::Dock && !s.closed && !shown.contains(&s.viewport) {
                s.closed = true;
            }
        }
    }
}

type HostRef = Rc<RefCell<Host>>;

/// Libère surfaces et GPU à la sortie de [`run`], panique comprise. Sans cela, le renderer de viewports immédiats, rangé
/// par egui dans un `thread_local`, garde l'hôte en vie et `wgpu` n'est détruit que par les destructeurs TLS du thread.
struct Teardown(HostRef);

impl Drop for Teardown {
    fn drop(&mut self) {
        // Remplacer le renderer libère l'ancienne closure, donc son `Rc` sur l'hôte.
        egui::Context::set_immediate_viewport_renderer(|_, _viewport: egui::ImmediateViewport<'_>| {});
        if let Ok(mut host) = self.0.try_borrow_mut() {
            host.shutdown();
        }
    }
}

/// Une passe du dock. Aucun emprunt de `host` n'est tenu pendant `run_ui` : l'UI y appelle `show_viewport_immediate`, qui
/// revient dans [`render_immediate_viewport`] et emprunte `host` à son tour.
fn run_frame(host: &HostRef) -> Result<(), HostError> {
    let Some((ctx, input, mut ui, info)) = host.borrow_mut().prepare_root() else { return Ok(()) };
    let out = ctx.run_ui(input, |root_ui| ui(root_ui, &info));
    let mut h = host.borrow_mut();
    h.main_ui = Some(ui);
    let paint = h.root_paint;
    h.finish_pass(ViewportId::ROOT, out, paint)?;
    h.close_unshown();
    let deferred: Vec<(ViewportId, egui::ViewportBuilder, Arc<egui::DeferredViewportUiCallback>)> =
        h.deferred.iter().filter(|(id, _)| h.deferred_wants_pass(**id)).map(|(id, d)| (*id, d.builder.clone(), Arc::clone(&d.callback))).collect();
    drop(h);

    // Viewports différés : chacun a sa propre passe, après celle du dock.
    for (id, builder, callback) in deferred {
        let (input, paint) = host.borrow_mut().prepare_child(id, &builder);
        let out = ctx.run_ui(input, |ui| callback(ui));
        let mut h = host.borrow_mut();
        if let Err(e) = h.finish_pass(id, out, paint) {
            tracing::error!("viewport {id:?} fermé (erreur de rendu) : {e}");
            if let Some(s) = h.surfs.iter_mut().find(|s| s.viewport == id) {
                s.closed = true;
            }
            h.dismissed.insert(id);
        }
    }
    Ok(())
}

/// Renderer des viewports immédiats d'egui (le rôle de `eframe::native::render_immediate_viewport`).
fn render_immediate_viewport(host: &HostRef, ctx: &egui::Context, viewport: egui::ImmediateViewport<'_>) {
    let egui::ImmediateViewport { ids: ViewportIdPair { this, .. }, builder, mut viewport_ui_cb } = viewport;
    let (input, paint) = host.borrow_mut().prepare_child(this, &builder);
    // Le callback de l'UI doit toujours être appelé (egui le exige), même si la surface n'est pas prête ou est fermée.
    let out = ctx.run_ui(input, |ui| viewport_ui_cb(ui));
    let mut h = host.borrow_mut();
    if let Err(e) = h.finish_pass(this, out, paint) {
        tracing::error!("viewport {this:?} fermé (erreur de rendu) : {e}");
        if let Some(s) = h.surfs.iter_mut().find(|s| s.viewport == this) {
            s.closed = true;
            s.dismissed = false;
        }
        h.dismissed.insert(this);
    }
}

/// Fichier déposé : egui n'en connaît que le chemin ; le contenu est lu à la demande (`bytes`).
#[derive(Debug)]
struct NativeFile(std::path::PathBuf);

impl egui::DroppedFile for NativeFile {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

fn dockcraft_uri_mime() -> String {
    "text/uri-list".to_owned()
}

pub(crate) fn run(rx: Receiver<Msg>, tx_self: Sender<Msg>, first: Init, api: GpuApi) -> Result<(), HostError> {
    let host: HostRef = Rc::new(RefCell::new(Host::new(first, tx_self.clone(), api)));
    // egui demande un redessin d'un viewport donné ; on le transmet à la boucle (le callback doit être `Send + Sync`).
    host.borrow().ctx.set_request_repaint_callback(move |info| {
        let _ = tx_self.send(Msg::Repaint(info.viewport_id, info.delay));
    });
    // Valable pour ce thread : c'est lui qui exécute les passes egui, donc les `show_viewport_immediate` de l'UI.
    egui::Context::set_immediate_viewport_renderer({
        let host = Rc::clone(&host);
        move |ctx, viewport| render_immediate_viewport(&host, ctx, viewport)
    });
    let _teardown = Teardown(Rc::clone(&host));
    let mut result = Ok(());

    'main: loop {
        let next = host.borrow().next_deadline();
        let mut msg = match next {
            Some(at) => rx.recv_timeout(at.saturating_duration_since(Instant::now())).ok(),
            None => match rx.recv() {
                Ok(m) => Some(m),
                Err(_) => break 'main,
            },
        };
        // On vide toute la file avant de redessiner : le backend envoie un `Wake` par événement (le pointeur en produit des
        // centaines par seconde) et egui un `Repaint` par image animée. Un message par tour de boucle, c'est une image
        // complète par message : la file ne se vidait plus tant que la souris bougeait.
        let mut handled = 0usize;
        while let Some(m) = msg.take() {
            handled += 1;
            match m {
                Msg::Stop => break 'main,
                Msg::Fatal(e) => {
                    result = Err(gpu(e));
                    break 'main;
                }
                Msg::Repaint(viewport, delay) => host.borrow_mut().request_repaint(viewport, delay),
                Msg::Wake => {}
            }
            msg = rx.try_recv().ok();
        }
        if handled > 50 {
            tracing::debug!("{handled} messages en attente traités avant l'image suivante");
        }

        {
            let mut h = host.borrow_mut();
            h.inject_key_repeat();
            if let Err(e) = h.drain_all() {
                result = Err(e);
                break 'main;
            }
        }
        host.borrow_mut().recover_dock();
        let needs_frame = host.borrow().needs_frame();
        if needs_frame {
            let started = Instant::now();
            if let Err(e) = run_frame(&host) {
                result = Err(e);
                break 'main;
            }
            if started.elapsed() > Duration::from_millis(100) {
                tracing::debug!("passe du dock (viewports compris) en {:?}", started.elapsed());
            }
        }
        if host.borrow_mut().reap() {
            break 'main;
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOTH: [wgpu::Backends; 2] = [wgpu::Backends::VULKAN, wgpu::Backends::GL];

    #[test]
    fn auto_keeps_vulkan_first() {
        assert_eq!(order_backends(BOTH.to_vec(), GpuApi::Auto, None), BOTH.to_vec());
        assert_eq!(order_backends(BOTH.to_vec(), GpuApi::Vulkan, None), BOTH.to_vec());
    }

    #[test]
    fn gl_goes_first_with_vulkan_as_fallback() {
        assert_eq!(order_backends(BOTH.to_vec(), GpuApi::Gl, None), vec![wgpu::Backends::GL, wgpu::Backends::VULKAN]);
    }

    #[test]
    fn a_missing_backend_is_not_invented() {
        assert_eq!(order_backends(vec![wgpu::Backends::VULKAN], GpuApi::Gl, None), vec![wgpu::Backends::VULKAN]);
    }

    #[test]
    fn the_environment_forces_a_single_backend_without_fallback() {
        assert_eq!(order_backends(BOTH.to_vec(), GpuApi::Vulkan, Some(wgpu::Backends::GL)), vec![wgpu::Backends::GL]);
        // Backend forcé mais non compilé : on retombe sur l'ordre normal plutôt que de n'en essayer aucun.
        assert_eq!(order_backends(vec![wgpu::Backends::VULKAN], GpuApi::Auto, Some(wgpu::Backends::GL)), vec![wgpu::Backends::VULKAN]);
    }

    fn builder(window_type: Option<egui::X11WindowType>, decorations: Option<bool>, app_id: &str) -> egui::ViewportBuilder {
        let mut b = egui::ViewportBuilder::default().with_app_id(app_id);
        b.window_type = window_type;
        b.decorations = decorations;
        b
    }

    #[test]
    fn the_ui_viewports_map_to_the_matching_surface() {
        use egui::X11WindowType as T;
        // Ce que déclarent aujourd'hui menu_ui, stack_ui, preview_ui, launcher et settings_ui (cf. leurs `ViewportBuilder`).
        assert_eq!(classify(&builder(Some(T::PopupMenu), Some(false), "dockcraft-menu")), Kind::Popup { grab: true });
        assert_eq!(classify(&builder(Some(T::Utility), Some(false), "dockcraft-stack")), Kind::Popup { grab: true });
        assert_eq!(classify(&builder(Some(T::PopupMenu), Some(false), "dockcraft-preview")), Kind::Popup { grab: false }, "l'aperçu suit le survol");
        assert_eq!(classify(&builder(Some(T::Normal), Some(false), "dockcraft-launcher")), Kind::Overlay);
        assert_eq!(classify(&builder(None, None, "dockcraft-prefs")), Kind::Toplevel);
        assert_eq!(classify(&builder(Some(T::Tooltip), Some(false), "x")), Kind::Popup { grab: false });
    }

    #[test]
    fn a_popup_on_the_dock_is_anchored_on_its_edge_facing_the_dock() {
        // Dock en bas : surface (0, 900) 1280×126, dont le socle ne couvre que le bas ; l'UI pose le menu (240×123) juste au-dessus
        // du bord extérieur du socle, soit à y = 833 (bord bas à 956). L'ancre est ce bord bas (y = 56 dans la surface), pas le
        // haut de la surface : sinon le menu flotterait de toute la zone de magnification au-dessus du socle.
        let dock = (egui::pos2(0.0, 900.0), egui::vec2(1280.0, 126.0));
        let a = popup_anchor(egui::pos2(644.0, 833.0), egui::vec2(240.0, 123.0), dock.0, dock.1, true);
        assert_eq!(a, (764, 56, 1, 1));
        // Dock en haut : le bord haut du popup (y = 170) est l'arête voulue → rectangle 1 px au-dessus.
        let a = popup_anchor(egui::pos2(644.0, 170.0), egui::vec2(240.0, 123.0), egui::pos2(0.0, 0.0), egui::vec2(1280.0, 126.0), true);
        assert_eq!(a, (764, 125, 1, 1), "clampé dans la surface : 169 > 125");
        let a = popup_anchor(egui::pos2(644.0, 100.0), egui::vec2(240.0, 123.0), egui::pos2(0.0, 0.0), egui::vec2(1280.0, 126.0), true);
        assert_eq!(a, (764, 99, 1, 1));
        // Dock à gauche (surface 126×800 en (0, 0)) : bord gauche du popup (x = 70) ; à droite (surface en (1154, 0)) : bord droit.
        let a = popup_anchor(egui::pos2(70.0, 300.0), egui::vec2(240.0, 123.0), egui::pos2(0.0, 0.0), egui::vec2(126.0, 800.0), true);
        assert_eq!(a, (69, 362, 1, 1));
        let a = popup_anchor(egui::pos2(900.0, 300.0), egui::vec2(240.0, 123.0), egui::pos2(1154.0, 0.0), egui::vec2(126.0, 800.0), true);
        assert_eq!(a, (0, 362, 1, 1), "bord droit du popup à 1140 : hors de la surface, clampé à 0");
    }

    #[test]
    fn the_popup_side_is_the_axis_it_is_furthest_from_the_dock() {
        let dock = egui::Rect::from_min_size(egui::pos2(0.0, 900.0), egui::vec2(1280.0, 126.0));
        let popup = |x, y| egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(240.0, 123.0));
        assert_eq!(popup_side(popup(644.0, 833.0), dock), Side::Above);
        assert_eq!(popup_side(popup(644.0, 1000.0), dock), Side::Below);
        let tall = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(126.0, 800.0));
        assert_eq!(popup_side(popup(100.0, 300.0), tall), Side::Right);
        assert_eq!(popup_side(popup(-300.0, 300.0), tall), Side::Left);
    }

    fn host_with_popups(grabs: &[bool]) -> Host {
        let (_, rx_host) = mpsc::channel();
        let first = Init { key: 1, display: 0, surface: 0, output: None, rx_host, ui: Box::new(|_, _| {}) };
        let mut host = Host::new(first, mpsc::channel().0, GpuApi::Auto);
        for (seq, &grab) in (1..).zip(grabs) {
            let id = ViewportId::from_hash_of(seq);
            let mut s = Surf::new(seq + 1, id, Role::Popup, seq, (0, 0), mpsc::channel().1, egui::Vec2::ZERO);
            s.grab = grab;
            host.surfs.push(s);
        }
        host
    }

    fn open_seqs(host: &Host) -> Vec<u64> {
        host.surfs.iter().filter(|s| s.role == Role::Popup && !s.closed).map(|s| s.seq).collect()
    }

    #[test]
    fn closing_a_popup_closes_those_stacked_on_it_but_not_those_below() {
        let mut host = host_with_popups(&[true, true, true]);
        host.surfs[2].closed = true; // le 2e popup
        host.close_popups_above_closed();
        assert_eq!(open_seqs(&host), [1]);
    }

    #[test]
    fn a_preview_leaves_before_the_next_popup_opens() {
        let mut host = host_with_popups(&[false]);
        host.clear_stale_popups();
        assert_eq!(host.surfs.len(), 1, "seul le dock reste");
        let mut host = host_with_popups(&[true, false]);
        host.clear_stale_popups();
        assert_eq!(open_seqs(&host), [1], "le menu parent reste ouvert");
    }

    #[test]
    fn a_cascaded_close_reaps_without_closing_the_dock() {
        let mut host = host_with_popups(&[true, true]);
        host.surfs[1].closed = true;
        assert!(!host.reap());
        assert_eq!(host.surfs.len(), 1);
    }

    #[test]
    fn a_panic_releases_the_host_before_the_thread_ends() {
        let host: HostRef = Rc::new(RefCell::new(host_with_popups(&[true])));
        let renderer = Rc::clone(&host);
        egui::Context::set_immediate_viewport_renderer(move |ctx, viewport| render_immediate_viewport(&renderer, ctx, viewport));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _teardown = Teardown(Rc::clone(&host));
            panic!("panique de rendu simulée");
        }));
        assert!(result.is_err());
        assert!(host.borrow().surfs.is_empty());
        assert_eq!(Rc::strong_count(&host), 1, "egui ne retient plus l'hôte");
    }

    #[test]
    fn a_withdrawn_dock_surface_keeps_the_host_alive() {
        let mut host = host_with_popups(&[true]);
        let (tx, rx) = mpsc::channel();
        host.surfs[0].rx_host = rx;
        tx.send(HostEvent::Closed).unwrap();
        host.drain_all().unwrap();
        host.recover_dock();
        assert!(!host.reap(), "le dock n'est pas détruit : il attend une nouvelle surface");
        assert!(host.surfs[0].lost && host.surfs.len() == 1, "le popup qu'il portait est fermé");
    }

    #[test]
    fn a_lost_connection_stops_the_host_with_an_error() {
        let mut host = host_with_popups(&[]);
        let (tx, rx) = mpsc::channel();
        host.surfs[0].rx_host = rx;
        tx.send(HostEvent::Disconnected).unwrap();
        assert!(matches!(host.drain_all(), Err(HostError::Disconnected)));
    }

    #[test]
    fn a_cascade_popup_is_anchored_on_the_right_edge_of_its_parent() {
        // Parent : menu en (100, 300), 240 de large ; sous-menu voulu à droite (340, 340) → bord droit du parent, y = 40.
        let a = popup_anchor(egui::pos2(340.0, 340.0), egui::vec2(200.0, 100.0), egui::pos2(100.0, 300.0), egui::vec2(240.0, 200.0), false);
        assert_eq!(a, (239, 40, 1, 1));
        // Toujours à l'intérieur du parent, même si l'UI demande plus loin.
        let a = popup_anchor(egui::pos2(900.0, 900.0), egui::vec2(10.0, 10.0), egui::pos2(100.0, 300.0), egui::vec2(240.0, 200.0), false);
        assert_eq!(a, (239, 199, 1, 1));
    }
}
