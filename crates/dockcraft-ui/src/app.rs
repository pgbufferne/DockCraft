//! Application egui : barre transparente, magnification gaussienne, masquage, menus et préférences.
//!
//! Ordre d'une image (`logic_step` puis `ui_step`, appelés par `eframe::App::{logic, ui}` ou par `HostedDock::frame`) :
//!   logic : fenêtre native → géométrie mesurée → événements du bureau → événements de config.toml →
//!           changements venus des préférences → icônes → placement/struts (si nécessaire) → layout ;
//!   ui    : dessin du Dock, puis lanceur, menu contextuel, préférences.
//!
//! Organisation : ce fichier porte l'état (`DockApp`), les erreurs et `run` ; chaque sous-module ajoute un groupe de
//! méthodes à `DockApp` (ils accèdent donc à ses champs privés) :
//!
//! | module          | rôle                                                                             |
//! | --------------- | -------------------------------------------------------------------------------- |
//! | `init`          | création : état initial, abonnements aux événements, serveur IPC                 |
//! | `frame`         | cycle d'image (`logic_step`, `ui_step`) partagé par eframe et l'hôte, réveils, thème |
//! | `hosted`        | pilotage par un hôte externe (layer-shell Wayland) : `HostedDock`, placement initial |
//! | `events`        | événements du bureau et commandes reçues (IPC, CLI)                              |
//! | `config_sync`   | modèle partagé, enregistrement, rechargement à chaud, épingles, piles            |
//! | `geometry`      | placement de la fenêtre, struts, région cliquable, masquage intelligent          |
//! | `paint`         | dessin du Dock ; sous-modules : `strip` (taille adaptative, magnification), `hidden`, `icon`, `hover`, `finish` |
//! | `actions`       | clic sur une icône, lancement des applications                                   |
//! | `menus`         | menus contextuels et exécution de leurs commandes                                |
//! | `popups`        | pile de dossier, aperçu des fenêtres, lanceur                                    |
//! | `prefs`         | fenêtre de préférences                                                           |
//! | `surfaces`      | surfaces secondaires d'un hôte layer-shell : demandes, retours, contenu          |
//! | `ipc`           | serveur IPC (JSON-RPC : CLI et MCP)                                              |
//! | `metrics`       | métriques en points logiques, choix du moniteur, rectangle de la fenêtre         |

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, atomic::AtomicBool, mpsc},
    time::Instant,
};

use dockcraft_core::{Config, ConfigEvent, ConfigStore, DockItem, DockLayout, DockModel, PxRect, WindowId, config::RenderBackend, ipc::Command};
use dockcraft_platform::{AppIndex, BackendError, BackendEvent, DesktopBackend, ScreenInfo};
use egui::Vec2;
use serde_json::Value;

use crate::{icons::IconLoader, launcher::Launcher, menu_ui::MenuSession, preview_ui::WindowPreviewPopup, settings_ui::PrefsWindow, stack_ui::StackPopup, visibility::Visibility};

mod actions;
mod config_sync;
mod events;
mod frame;
mod geometry;
mod hosted;
mod init;
mod ipc;
mod menus;
mod metrics;
mod paint;
mod popups;
mod prefs;
mod surfaces;

pub use self::hosted::{
    FileDrop, HostEvent, HostEvents, HostSurfaceSupport, HostedDock, OverlayRequest, PREFS_APP_ID, PopupKind, PopupRequest, SurfaceCommand, SurfaceKind, SurfaceLink, SurfaceRenderer, SurfaceRequest,
    WindowRequest, hosted_output, place_hosted,
};
pub(crate) use self::metrics::monitor_labels;
use self::metrics::{Metrics, select_monitor, window_rect};

#[derive(Debug, thiserror::Error)]
pub enum UiError {
    /// Fenêtre ou moteur de rendu (winit, OpenGL, wgpu) : seul cas où un changement de moteur peut aider.
    #[error("interface graphique: {0}")]
    Gui(String),
    /// Échec dans notre propre code au démarrage (socket IPC déjà pris, serveur d'affichage…) : sans rapport avec le rendu.
    #[error("démarrage de l'application: {0}")]
    App(String),
    #[error(transparent)]
    Backend(#[from] BackendError),
}

impl UiError {
    /// L'erreur vient-elle de la création de la fenêtre ou du moteur de rendu ? Seul ce cas justifie le repli glow → wgpu :
    /// une seconde instance (socket IPC déjà pris) ne doit pas faire basculer la configuration sur un autre moteur.
    pub fn is_renderer_failure(&self) -> bool {
        matches!(self, UiError::Gui(_))
    }
}

pub struct RunArgs {
    pub config_path: PathBuf,
    pub config: Config,
    pub backend: Arc<dyn DesktopBackend>,
    pub index: Arc<AppIndex>,
    /// `None` : pas de serveur IPC.
    pub socket_path: Option<PathBuf>,
}

// ───────────────────────────── application ─────────────────────────────

struct DockApp {
    cfg: Config,
    cfg_path: PathBuf,
    /// `None` si la surveillance de config.toml n'a pas pu démarrer : on sauvegarde alors directement.
    store: Option<ConfigStore>,
    cfg_rx: mpsc::Receiver<ConfigEvent>,
    config_error: Option<String>,
    socket_path: Option<PathBuf>,

    backend: Arc<dyn DesktopBackend>,
    index: Arc<AppIndex>,
    model: Arc<Mutex<DockModel>>,
    backend_rx: mpsc::Receiver<BackendEvent>,
    cmd_rx: mpsc::Receiver<Command>,
    folder_pick_tx: mpsc::Sender<PathBuf>,
    folder_pick_rx: mpsc::Receiver<PathBuf>,
    icons: IconLoader,

    layout: DockLayout,
    layout_dirty: bool,
    metrics: Metrics,

    launcher: Option<Launcher>,
    launcher_closed_at: Option<Instant>,
    menu: Option<MenuSession>,
    stack_popup: Option<StackPopup>,
    preview_popup: Option<WindowPreviewPopup>,
    ignore_next_stack_click: bool,

    /// Levé par le thread qui vide la corbeille : l'icône (pleine/vide) doit être réévaluée.
    trash_refresh: Arc<AtomicBool>,
    prefs: Option<PrefsWindow>,

    monitor: PxRect,
    screen: Option<ScreenInfo>,
    /// Rectangle demandé au WM, et géométrie réellement mesurée (position absolue + taille).
    wanted_rect: Option<PxRect>,
    win_geom: Option<PxRect>,
    geom_polls: u32,
    /// `Capabilities::positioning` : `false` → pas de boucle de mesure ni de nouvelle demande de placement.
    can_position: bool,
    last_geom_poll: Instant,
    reasserts: u8,
    content: Vec2,
    diag: Arc<Mutex<Value>>,

    native: Option<u64>,
    need_place: bool,
    placed_ppp: f32,
    last_region: Option<Vec<PxRect>>,

    visibility: Visibility,
    /// Géométrie de la fenêtre active (px absolus) et étendue de la bande non agrandie (points) : masquage intelligent.
    active_rect: Option<PxRect>,
    strip_extent: (f32, f32),

    intensity: f32,
    last_pointer_seen: bool,
    last_cursor_main: f32,
    scroll_offset: f32,
    max_dock_items: Option<usize>,
    last_tick: Instant,
    hovered: Option<DockItem>,
    /// Identifiant de l'application épinglée en cours de glisser-déposer.
    drag_pinned: Option<String>,
    /// app_id → (début, arrêt dès que l'application a une fenêtre)
    bounce: HashMap<String, (Instant, bool)>,

    /// `Some` quand le Dock est piloté par un hôte externe (layer-shell Wayland) et non par eframe :
    /// `Command::Quit` / « Quitter » préviennent alors l'hôte par ce canal.
    quit_tx: Option<mpsc::Sender<()>>,
    /// Icônes au repos vues pendant l'image en cours (fenêtre → rectangle en points, repère de la surface).
    icon_hints: Vec<(WindowId, egui::Rect)>,
    /// Dernier rectangle (px absolus) transmis à `set_window_icon_geometry` pour chaque fenêtre.
    sent_icon_rects: HashMap<WindowId, PxRect>,
    last_prefs_spawn: Option<Instant>,

    /// Contexte egui du Dock : chaque surface secondaire a le sien, mais ce que ses actions touchent (configuration,
    /// disposition, rebonds) se redessine dans le Dock.
    dock_ctx: egui::Context,
    /// `Some` quand l'hôte ouvre des surfaces secondaires : demandes du Dock (cf. `surfaces`).
    surface_tx: Option<mpsc::Sender<SurfaceCommand>>,
    host_rx: Option<mpsc::Receiver<HostEvent>>,
    surface_support: HostSurfaceSupport,
    /// Surfaces ouvertes chez l'hôte, avec la signature de leur demande (une autre signature remplace la surface).
    open_surfaces: HashMap<SurfaceKind, u64>,
}

const BOUNCE_SECONDS: f32 = 3.0;
const MAGNIFY_ENTER_MS: f32 = 90.0;
const MAGNIFY_LEAVE_MS: f32 = 140.0;

fn renderer(cfg: &Config) -> eframe::Renderer {
    match cfg.render.backend {
        #[cfg(feature = "glow")]
        RenderBackend::Glow => eframe::Renderer::Glow,
        #[cfg(feature = "wgpu")]
        RenderBackend::Wgpu => eframe::Renderer::Wgpu,
        #[allow(unreachable_patterns)]
        _ => eframe::Renderer::default(),
    }
}

/// Backend X11 retenu alors qu'une session Wayland est présente (`WAYLAND_DISPLAY`) : on impose aussi X11 (XWayland) à winit,
/// pour que la fenêtre du Dock et le backend `x11rb` parlent au même serveur. `std::env::remove_var` est `unsafe`
/// (interdit ici) : on passe par le constructeur de boucle d'événements.
#[cfg(target_os = "linux")]
fn x11_event_loop_hook(backend: &str) -> Option<eframe::EventLoopBuilderHook> {
    let on_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    (backend == "x11" && on_wayland).then(|| {
        Box::new(|builder: &mut eframe::EventLoopBuilder<eframe::UserEvent>| {
            use winit::platform::x11::EventLoopBuilderExtX11;
            builder.with_x11();
        }) as eframe::EventLoopBuilderHook
    })
}

#[cfg(not(target_os = "linux"))]
fn x11_event_loop_hook(_backend: &str) -> Option<eframe::EventLoopBuilderHook> {
    None
}

/// Ouvre la fenêtre du Dock et bloque jusqu'à sa fermeture.
pub fn run(args: RunArgs) -> Result<(), UiError> {
    let m = Metrics::new(&args.config);
    let screen = args.backend.screen_info()?;
    // Taille et position initiales (ppp supposé = 1) : corrigées dès la première image par `apply_geometry`.
    let mon = select_monitor(&screen, args.config.dock.monitor_index).rect;
    let r = window_rect(args.config.dock.position, &m, mon, 1.0);

    let app_icon = image::load_from_memory(include_bytes!("../../../assets/dockcraft.png")).ok().map(|img| {
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        egui::IconData { rgba: rgba.into_raw(), width: w, height: h }
    });

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("DockCraft")
        .with_app_id("dockcraft")
        .with_decorations(false)
        .with_transparent(true)
        // Redimensionnable : `false` ferait poser des indications de taille min = max au WM, qui refuserait
        // ensuite tout changement (taille d'icône, bascule bas → gauche…) demandé par `place_window`.
        .with_resizable(true)
        .with_taskbar(false)
        .with_always_on_top()
        .with_window_type(egui::X11WindowType::Dock)
        .with_inner_size([r.w as f32, r.h as f32])
        .with_position([r.x as f32, r.y as f32]);
    if let Some(icon) = app_icon {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: renderer(&args.config),
        event_loop_builder: x11_event_loop_hook(args.backend.name()),
        // wgpu n'est que le moteur de secours (glow est le défaut) : on le fait peser le moins possible.
        #[cfg(feature = "wgpu")]
        wgpu_options: crate::wgpu_light::configuration(),
        ..Default::default()
    };

    eframe::run_native("DockCraft", options, Box::new(move |cc| Ok(Box::new(DockApp::new(cc.egui_ctx.clone(), args, None)?)))).map_err(|e| match e {
        // Erreur remontée par `DockApp::new` (notre code), pas par le moteur de rendu.
        eframe::Error::AppCreation(inner) => UiError::App(inner.to_string()),
        other => UiError::Gui(other.to_string()),
    })
}
