//! Application egui : barre transparente, magnification gaussienne, masquage, menus et préférences.
//!
//! Ordre d'une image (`eframe::App::logic` puis `ui`) :
//!   logic : fenêtre native → géométrie mesurée → événements du bureau → événements de config.toml →
//!           changements venus des préférences → icônes → placement/struts (si nécessaire) → layout ;
//!   ui    : dessin du Dock, puis lanceur, menu contextuel, préférences.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use dockcraft_core::{
    AppCatalog, Config, ConfigEvent, ConfigStore, DockItem, DockLayout, DockModel, DockPosition, HideMode, ItemKind, Language, PxRect, ThemeMode,
    config::{HoverPreviewMode, RenderBackend, StackConfig},
    ipc::{Command, Handler, RpcError},
    magnify::{self, MagnifyParams, StripItem},
    model::Slot,
};
use dockcraft_platform::{AppIndex, BackendError, BackendEvent, DesktopBackend, MonitorInfo, ScreenInfo, StrutReservation, WakeFn, ipc_transport, launch};
use egui::{Align2, Color32, CornerRadius, FontId, Rect, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde_json::{Value, json};


use crate::{
    icons::IconLoader,
    launcher::{Launcher, Outcome},
    render::{Frame, bounce_offset, palette},
    menu_builders::{self, AppEntryData, AppMenuData, CategoryData, WindowEntry},
    menu_ui::{MenuCommand, MenuItem, MenuSession},
    settings_ui::{PrefsEnv, PrefsWindow, Tab},
    visibility::{Inputs, Visibility, Zone},
    stack_ui::{StackOutcome, StackPopup},
    preview_ui::{PreviewOutcome, PreviewWindowItem, WindowPreviewPopup},


};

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

// ───────────────────────────── métriques ─────────────────────────────

/// Toutes les longueurs sont en points logiques ; la conversion en pixels se fait au dernier moment.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Metrics {
    icon: f32,
    gap: f32,
    pad: f32,
    margin: f32,
    /// Épaisseur du socle.
    shelf: f32,
    /// Dépassement maximal des icônes agrandies au-delà du socle.
    grow: f32,
    /// Hauteur réservée aux rebonds et à l'étiquette (liste de fenêtres comprise).
    extra: f32,
}

/// Lignes de titres de fenêtres affichables sous une icône (aperçu au survol).
const PREVIEW_LINES: usize = 5;
/// Épaisseur de la bande de contact avec le bord de l'écran quand le Dock est masqué.
#[cfg(windows)]
const EDGE_PX: f32 = 6.0;
#[cfg(not(windows))]
const EDGE_PX: f32 = 2.0;

impl Metrics {
    fn new(cfg: &Config) -> Self {
        let d = &cfg.dock;
        let shelf = d.icon_size + 2.0 * d.padding;
        let grow = if d.magnification_enabled { d.icon_size * (d.magnification_scale - 1.0) } else { 0.0 };
        let label = if !d.show_labels {
            0.0
        } else if d.position.is_horizontal() {
            34.0
        } else {
            190.0
        };

        Self { icon: d.icon_size, gap: d.spacing, pad: d.padding, margin: d.margin, shelf, grow, extra: grow + d.icon_size * 0.5 + label }
    }
    /// Épaisseur totale de la fenêtre (distance bord d'écran → bord intérieur).
    fn window_thickness(&self) -> f32 {
        self.margin + self.shelf + self.extra
    }
}

/// Moniteurs dans l'ordre de `monitor_index` : le principal d'abord, puis de gauche à droite.
fn ordered_monitors(screen: &ScreenInfo) -> Vec<&MonitorInfo> {
    let mut v: Vec<&MonitorInfo> = screen.monitors.iter().collect();
    v.sort_by_key(|m| (!m.primary, m.rect.x, m.rect.y));
    v
}

fn select_monitor(screen: &ScreenInfo, index: usize) -> MonitorInfo {
    let v = ordered_monitors(screen);
    match v.get(index) {
        Some(m) => (*m).clone(),
        None => {
            tracing::warn!("moniteur n°{index} absent ({} détecté(s)) : repli sur le principal", v.len());
            v[0].clone()
        }
    }
}

/// Rectangle de la fenêtre du Dock en pixels, sur le moniteur donné.
fn window_rect(pos: DockPosition, m: &Metrics, mon: PxRect, ppp: f32) -> PxRect {
    let t = (m.window_thickness() * ppp).ceil() as u32;
    match pos {
        DockPosition::Top => PxRect::new(mon.x, mon.y, mon.w, t),
        DockPosition::Bottom => PxRect::new(mon.x, mon.y + mon.h as i32 - t as i32, mon.w, t),
        DockPosition::Left => PxRect::new(mon.x, mon.y, t, mon.h),
        DockPosition::Right => PxRect::new(mon.x + mon.w as i32 - t as i32, mon.y, t, mon.h),
    }
}


/// Ce qui est sous le curseur lors d'un clic droit : détermine le menu affiché.
#[derive(Debug, Clone)]
enum MenuTarget {
    /// Séparateur ou marge vide du Dock : menu global direct.
    Global,
    Item(DockItem),
}

// ───────────────────────────── IPC ─────────────────────────────

struct IpcHandler {
    model: Arc<Mutex<DockModel>>,
    index: Arc<AppIndex>,
    tx: Mutex<mpsc::Sender<Command>>,
    ctx: egui::Context,
    /// Géométrie et écrans, mis à jour par l'UI : sortie de `dockcraft --state` pour le diagnostic.
    diag: Arc<Mutex<Value>>,
}

impl IpcHandler {
    fn state(&self) -> Value {
        let m = self.model.lock().unwrap_or_else(|e| e.into_inner());
        json!({
            "pinned": m.pinned,
            "active": m.active.map(|w| w.0),
            "badges": m.badges,
            "windows": m.windows.iter().map(|w| json!({"id": w.id.0, "title": w.title, "app_id": w.app_id, "minimized": w.minimized})).collect::<Vec<_>>(),
            "display": self.diag.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            "background_apps": m.background_apps,
        })
    }
}

impl Handler for IpcHandler {
    fn handle(&self, cmd: Command) -> Result<Value, RpcError> {
        match &cmd {
            Command::State => return Ok(self.state()),
            Command::Pin { app } if !self.index.is_installed(app) => return Err(RpcError::invalid_params(format!("application introuvable: {app}"))),
            Command::Prefs { tab: Some(t) } if Tab::from_name(t).is_none() => return Err(RpcError::invalid_params("onglet inconnu (appearance, position, windows, advanced)")),
            _ => {}
        }
        self.tx.lock().map_err(|_| RpcError::internal("verrou empoisonné"))?.send(cmd).map_err(|_| RpcError::internal("le Dock se ferme"))?;
        self.ctx.request_repaint(); // réveille la boucle UI
        Ok(json!({ "ok": true }))
    }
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
}

const BOUNCE_SECONDS: f32 = 3.0;
const MAGNIFY_ENTER_MS: f32 = 90.0;
const MAGNIFY_LEAVE_MS: f32 = 140.0;

impl DockApp {
    fn new(cc: &eframe::CreationContext<'_>, args: RunArgs) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let RunArgs { config_path, config, backend, index, socket_path } = args;
        let ctx = cc.egui_ctx.clone();
        let model = Arc::new(Mutex::new(DockModel::new(&config)));
        let (folder_pick_tx, folder_pick_rx) = mpsc::channel();
        let wake: WakeFn = {
            let ctx = ctx.clone();
            Arc::new(move || ctx.request_repaint())
        };

        // Événements du bureau (fenêtres ouvertes, fenêtre active, écrans).
        let (btx, backend_rx) = mpsc::channel();
        backend.start_event_stream(btx, Arc::clone(&wake))?;

        // Synchronisation bidirectionnelle de config.toml : sauvegarde différée + surveillance du fichier.
        let (cfg_tx, cfg_rx) = mpsc::channel();
        let store = match ConfigStore::start(config_path.clone(), config.clone(), cfg_tx, Arc::clone(&wake)) {
            Ok(s) => Some(s),
            Err(e) => {
                tracing::warn!("rechargement à chaud de config.toml désactivé: {e}");
                None
            }
        };


        // Commandes IPC (CLI / agents MCP).
        let diag = Arc::new(Mutex::new(Value::Null));
        let (ctx_tx, cmd_rx) = mpsc::channel();
        if let Some(path) = &socket_path {
            let handler = Arc::new(IpcHandler { model: Arc::clone(&model), index: Arc::clone(&index), tx: Mutex::new(ctx_tx), ctx: ctx.clone(), diag: Arc::clone(&diag) });
            // Socket Unix ou named pipe selon la plateforme : même appel (`dockcraft_platform::ipc_transport`).
            match ipc_transport::serve(path, handler) {
                Ok(_) => tracing::info!("IPC à l'écoute sur {}", path.display()),
                // Une autre instance répond déjà : on s'arrête (le message est celui de `serve`).
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => return Err(e.into()),
                // Tout autre échec (dossier d'exécution absent, droits…) prive seulement le Dock de sa CLI / de MCP.
                Err(e) => tracing::warn!("IPC indisponible sur {} : {e} (le Dock démarre sans)", path.display()),
            }
        }

        let icons = IconLoader::new(&ctx, Arc::clone(&backend));
        Ok(Self {
            metrics: Metrics::new(&config),
            cfg: config,
            cfg_path: config_path,
            store,
            cfg_rx,
            config_error: None,
            socket_path,
            backend,
            index,
            model,
            backend_rx,
            cmd_rx,
            folder_pick_tx,
            folder_pick_rx,
            icons,
            layout: DockLayout::default(),
            layout_dirty: true,
            launcher: None,
            launcher_closed_at: None,
            menu: None,
            stack_popup: None,
            preview_popup: None,
            ignore_next_stack_click: false,
            trash_refresh: Arc::new(AtomicBool::new(false)),
            prefs: None,
            monitor: PxRect::default(),
            screen: None,
            wanted_rect: None,
            win_geom: None,
            geom_polls: 0,
            last_geom_poll: Instant::now(),
            reasserts: 0,
            content: Vec2::ZERO,
            diag,
            native: None,
            need_place: true,
            placed_ppp: 0.0,
            last_region: None,
            visibility: Visibility::default(),
            active_rect: None,
            strip_extent: (0.0, 0.0),
            intensity: 0.0,
            last_pointer_seen: false,
            last_cursor_main: 0.0,
            scroll_offset: 0.0,
            max_dock_items: None,
            last_tick: Instant::now(),
            hovered: None,
            drag_pinned: None,
            bounce: HashMap::new(),
        })
    }

    fn model(&self) -> std::sync::MutexGuard<'_, DockModel> {
        self.model.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn add_stack_folder(&mut self, ctx: &egui::Context, folder: PathBuf) {
    if !folder.is_dir() {
        return;
    }
    let path_str = folder.to_string_lossy().into_owned();
    let already = self.cfg.stacks.iter().any(|s| dockcraft_core::config::expand_tilde(&s.path) == folder || s.path == path_str);
    if !already {
        self.edit_config(ctx, |c| {
            c.stacks.push(StackConfig {
                path: path_str,
                label: None,
                display: dockcraft_core::config::StackDisplay::Fan,
            });
        });
        self.flush_config();
    }
}

    // ── configuration : application immédiate, sauvegarde différée ──────────

    /// Applique une nouvelle configuration. `save` : vient de l'UI (menu, préférences, CLI) et doit être
    /// écrite dans config.toml ; sinon elle vient du fichier lui-même (rechargement) et on ne le réécrit pas.
    ///
    /// C'est ici que se décide ce qui doit être recalculé :
    ///  * métriques, position, mode de masquage, moniteur → `need_place` : `apply_geometry` replace la fenêtre
    ///    et **réécrit `_NET_WM_STRUT_PARTIAL`** (réservé en `AlwaysVisible`, libéré sinon) ;
    ///  * épinglées, zones → reconstruction du layout ; thème, opacité, indicateurs → simple repaint.
    fn set_config(&mut self, ctx: &egui::Context, mut new: Config, save: bool) {
        new.sanitize();
        if new == self.cfg {
            return;
        }
        let old = std::mem::replace(&mut self.cfg, new);
        let metrics = Metrics::new(&self.cfg);
        if metrics != self.metrics || old.dock.position != self.cfg.dock.position || old.dock.hide_mode != self.cfg.dock.hide_mode || old.dock.monitor_index != self.cfg.dock.monitor_index {
            self.need_place = true;
        }
        self.metrics = metrics;
        if old.render != self.cfg.render {
            tracing::info!("le moteur de rendu ne change qu'au prochain démarrage");
        }
        let cfg = self.cfg.clone();
        self.model().apply_config(&cfg);
        self.layout_dirty = true;
        if let Some(p) = &self.prefs {
            p.push_config(&self.cfg);
        }
        self.refresh_prefs_env(ctx);
        if save {
            self.save_config();
        }
        ctx.request_repaint();
    }

    fn save_config(&self) {
        match &self.store {
            Some(store) => store.save_debounced(self.cfg.clone()),
            None => {
                if let Err(e) = self.cfg.save_atomic(&self.cfg_path) {
                    tracing::warn!("enregistrement de la configuration: {e}");
                }
            }
        }
    }

    fn persist_pins(&mut self, ctx: &egui::Context) {
        let mut cfg = self.cfg.clone();
        cfg.pinned = self.model().pinned.clone();
        self.set_config(ctx, cfg, true);
    }

    fn reload_config(&mut self, ctx: &egui::Context) {
        match Config::load_or_default(&self.cfg_path) {
            Ok(cfg) => {
                self.config_error = None;
                self.index.reload();
                self.set_config(ctx, cfg, false);
            }
            Err(e) => {
                tracing::warn!("rechargement refusé, configuration conservée: {e}");
                self.config_error = Some(e.to_string());
            }
        }
        self.refresh_prefs_env(ctx);
    }

    fn drain_config_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.cfg_rx.try_recv() {
            match ev {
                ConfigEvent::Reloaded(cfg) => {
                    tracing::info!("config.toml modifié : rechargement à chaud");
                    self.config_error = None;
                    self.set_config(ctx, cfg, false);
                }
                ConfigEvent::Invalid(msg) => {
                    tracing::warn!("config.toml invalide, configuration conservée: {msg}");
                    self.config_error = Some(msg);
                }
                ConfigEvent::SaveFailed(msg) => {
                    tracing::warn!("enregistrement de config.toml: {msg}");
                    self.config_error = Some(format!("enregistrement impossible : {msg}"));
                }
            }
            self.refresh_prefs_env(ctx);
        }
    }

    // ── fenêtre native ──────────────────────────────────────────────────────

    /// Récupère l'identifiant natif de la fenêtre créée par winit (XID sous X11, HWND sous Windows), une seule fois.
    fn bind_native_window(&mut self, frame: &eframe::Frame) {
        if self.native.is_some() {
            return;
        }
        let id = frame.window_handle().ok().and_then(|h| match h.as_raw() {
            RawWindowHandle::Xcb(h) => Some(u64::from(h.window.get())),
            RawWindowHandle::Xlib(h) => Some(u64::from(h.window)),
            // Le backend Windows reconstruit le HWND par `id as usize` (cf. `win32::hwnd_of`).
            RawWindowHandle::Win32(h) => Some(h.hwnd.get() as usize as u64),
            _ => None,
        });
        if let Some(id) = id {
            // Type DOCK, STICKY, ABOVE, tous les bureaux : redondant avec `with_window_type`, mais
            // indispensable pour l'état « sticky/above » d'une fenêtre déjà mappée.
            if let Err(e) = self.backend.setup_dock_window(id, self.cfg.dock.position) {
                tracing::warn!("configuration EWMH du Dock: {e}");
            }
            self.native = Some(id);
        }
    }

    /// Place la fenêtre sur le moniteur choisi et réécrit les struts.
    ///
    /// Déclenché par `need_place` : au démarrage, changement d'écran (RandR), d'échelle, ou de réglage
    /// (taille d'icône, position, moniteur, **mode de masquage**…). Les struts sont réservés seulement en
    /// `AlwaysVisible` ; `StrutReservation::for_edge` remet à zéro les autres bords, donc un changement de
    /// position ne laisse jamais d'ancienne réservation derrière lui.
    fn apply_geometry(&mut self, ctx: &egui::Context, ppp: f32) {
        let Some(win) = self.native else { return };
        let screen = match self.backend.screen_info() {
            Ok(s) => s,
            Err(e) => return tracing::warn!("écrans: {e}"),
        };
        let mon = select_monitor(&screen, self.cfg.dock.monitor_index).rect;
        self.monitor = mon;
        let pos = self.cfg.dock.position;
        let rect = window_rect(pos, &self.metrics, mon, ppp);
        if let Err(e) = self.backend.place_window(win, rect) {
            tracing::warn!("placement: {e}");
        }
        // Le WM peut déplacer ou redimensionner la fenêtre : on mesure ensuite (cf. `poll_geometry`).
        self.wanted_rect = Some(rect);
        self.geom_polls = 40;
        self.reasserts = 0;
        let strut = (self.cfg.dock.hide_mode == HideMode::AlwaysVisible).then(|| {
            let thickness = ((self.metrics.margin + self.metrics.shelf) * ppp).ceil() as u32;
            StrutReservation::for_edge(pos, thickness, mon, screen.size)
        });
        if let Err(e) = self.backend.reserve_space(win, strut) {
            tracing::warn!("struts: {e}");
        }
        self.placed_ppp = ppp;
        self.need_place = false;
        self.last_region = None;
        self.screen = Some(screen);
        self.refresh_prefs_env(ctx);
    }

    /// Mesure la fenêtre réellement obtenue pendant ~4 s après chaque placement (le gestionnaire de
    /// fenêtres répond de façon asynchrone, et Muffin peut décaler ou rogner un dock). Si la demande
    /// n'est pas respectée, elle est renouvelée ; le dessin se centre ensuite sur la position mesurée.
    fn poll_geometry(&mut self, ctx: &egui::Context) {
        let Some(win) = self.native else { return };
        if self.geom_polls == 0 {
            return;
        }
        if self.last_geom_poll.elapsed() < Duration::from_millis(100) {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        self.last_geom_poll = Instant::now();
        self.geom_polls -= 1;
        match self.backend.window_geometry(win) {
            Ok(g) => {
                if self.win_geom != Some(g) {
                    self.win_geom = Some(g);
                    ctx.request_repaint();
                }
                if let Some(want) = self.wanted_rect.filter(|w| *w != g) {
                    if self.reasserts < 3 && self.geom_polls % 8 == 0 {
                        self.reasserts += 1;
                        tracing::debug!("fenêtre du Dock: demandé {want:?}, obtenu {g:?} — nouvelle demande");
                        let _ = self.backend.place_window(win, want);
                    }
                }
            }
            Err(e) => tracing::warn!("géométrie de la fenêtre: {e}"),
        }
        if self.geom_polls == 0 {
            self.log_display(ctx.pixels_per_point());
        } else {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Résumé unique de l'affichage (log `info` + sortie de `dockcraft --state`).
    fn log_display(&self, ppp: f32) {
        let info = json!({
            "backend": self.backend.name(),
            "ppp": ppp,
            "monitors": self.screen.as_ref().map(|s| ordered_monitors(s).iter().enumerate().map(|(i, m)| json!({"index": i, "name": m.name, "x": m.rect.x, "y": m.rect.y, "w": m.rect.w, "h": m.rect.h, "primary": m.primary})).collect::<Vec<_>>()),
            "virtual_screen": self.screen.as_ref().map(|s| json!([s.size.0, s.size.1])),
            "chosen_monitor": [self.monitor.x, self.monitor.y, self.monitor.w, self.monitor.h],
            "window_wanted": self.wanted_rect.map(|r| [r.x, r.y, r.w as i32, r.h as i32]),
            "window_actual": self.win_geom.map(|r| [r.x, r.y, r.w as i32, r.h as i32]),
            "egui_content_pt": [self.content.x, self.content.y],
        });
        tracing::info!("affichage: {info}");
        if let Ok(mut d) = self.diag.lock() {
            *d = info;
        }
    }

    /// Centre de la bande sur l'axe principal, en points, dans le repère de la fenêtre :
    /// le centre du **moniteur** vu depuis la position **réelle** de la fenêtre.
    fn strip_center(&self, ppp: f32, fr: &Frame) -> f32 {
        let Some(g) = self.win_geom else { return fr.main_len() / 2.0 };
        let (monitor_center, window_origin) = if self.cfg.dock.position.is_horizontal() {
            (self.monitor.x as f32 + self.monitor.w as f32 / 2.0, g.x as f32)
        } else {
            (self.monitor.y as f32 + self.monitor.h as f32 / 2.0, g.y as f32)
        };
        (monitor_center - window_origin) / ppp
    }

    // ── événements ──────────────────────────────────────────────────────────

    fn drain_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.backend_rx.try_recv() {
            match ev {
                BackendEvent::Snapshot(s) => {
                    self.active_rect = s.active_geometry;
                    self.model().apply_snapshot_with_background(s.windows, s.active, s.background_apps);
                    self.layout_dirty = true;
                }
                BackendEvent::ActiveGeometry(g) => {
                    self.active_rect = g;
                    ctx.request_repaint(); // le masquage intelligent réévalue le chevauchement
                }
                BackendEvent::ScreenChanged => self.need_place = true,
            }
        }
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            self.apply_command(ctx, cmd);
        }
    }

    fn apply_command(&mut self, ctx: &egui::Context, cmd: Command) {
        match cmd {
            Command::Pin { app } => {
                if self.model().pin(&app) {
                    self.persist_pins(ctx);
                }
            }
            Command::Unpin { app } => {
                if self.model().unpin(&app) {
                    self.persist_pins(ctx);
                }
            }
            Command::Badge { app, count } => self.model().set_badge(&app, count),
            Command::Bounce { app } => {
                self.bounce.insert(app, (Instant::now(), false));
            }
            Command::Reload => self.reload_config(ctx),
            Command::Prefs { tab } => self.open_prefs(ctx, tab.as_deref().and_then(Tab::from_name)),
            Command::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Command::State => {} // traité côté IPC
        }
        self.layout_dirty = true;
    }

    // ── menus et préférences ────────────────────────────────────────────────

    fn prefs_env(&self, ctx: &egui::Context) -> PrefsEnv {
        let ppp = ctx.pixels_per_point();
        let monitors = self
            .screen
            .as_ref()
            .map(|s| ordered_monitors(s).iter().enumerate().map(|(i, m)| format!("{i} — {} ({}×{}){}", if m.name.is_empty() { "écran" } else { &m.name }, m.rect.w, m.rect.h, if m.primary { " · principal" } else { "" })).collect())
            .unwrap_or_default();
        let m = self.monitor;
        PrefsEnv {
            config_path: self.cfg_path.clone(),
            socket_path: self.socket_path.clone(),
            monitors,
            dark: self.dark_mode(ctx),
            backend: self.backend.name(),
            config_error: self.config_error.clone(),
            center: pos2((m.x as f32 + m.w as f32 / 2.0) / ppp, (m.y as f32 + m.h as f32 / 2.0) / ppp - 20.0),
        }
    }

    fn refresh_prefs_env(&self, ctx: &egui::Context) {
        if let Some(p) = &self.prefs {
            p.update_env(self.prefs_env(ctx));
        }
    }

    fn open_prefs(&mut self, ctx: &egui::Context, tab: Option<Tab>) {
        let env = self.prefs_env(ctx);
        match &self.prefs {
            Some(p) => {
                p.update_env(env);
                if let Some(t) = tab {
                    p.set_tab(t);
                }
                ctx.send_viewport_cmd_to(p.id(), egui::ViewportCommand::Focus);
            }
            None => self.prefs = Some(PrefsWindow::new(&self.cfg, env, tab.unwrap_or(Tab::Appearance))),
        }
    }

    /// Ouvre le menu contextuel adapté à `target`, ancré au bord extérieur du Dock sous le curseur
    /// (`local` : points, repère de la fenêtre du Dock).
    fn open_context_menu(&mut self, ppp: f32, local: egui::Pos2, target: MenuTarget) {
        let lang = self.cfg.dock.language;
        let items = match &target {
            MenuTarget::Global => menu_builders::dock_global_menu_items(&self.cfg, lang),
            MenuTarget::Item(item) => self.item_menu_items(item, lang),
        };
        // Le menu s'ancre au bord extérieur du socle (pas sur le curseur) : il ne recouvre jamais le Dock.
        let m = self.metrics;
        let inner = m.margin + m.shelf;
        let local = match self.cfg.dock.position {
            DockPosition::Top => pos2(local.x, local.y.max(inner)),
            DockPosition::Bottom => pos2(local.x, local.y.min(self.content.y - inner)),
            DockPosition::Left => pos2(local.x.max(inner), local.y),
            DockPosition::Right => pos2(local.x.min(self.content.x - inner), local.y),
        };

        let origin = self.win_geom.or(self.wanted_rect).map_or(Vec2::ZERO, |g| vec2(g.x as f32, g.y as f32) / ppp);
        let mon = self.monitor;
        let monitor = Rect::from_min_size(pos2(mon.x as f32 / ppp, mon.y as f32 / ppp), vec2(mon.w as f32 / ppp, mon.h as f32 / ppp));
        self.menu = Some(MenuSession::new(items, local + origin, self.cfg.dock.position, monitor));
    }

    /// Routage : le type de l'élément survolé décide du menu (cf. `menu_builders`).
    fn item_menu_items(&self, item: &DockItem, lang: Language) -> Vec<MenuItem> {
        match item.kind {
            ItemKind::Launcher => menu_builders::launcher_menu_items(self.category_data(), &self.cfg, lang),
            ItemKind::Stack => menu_builders::stack_menu_items(item.key.clone(), item.folder.clone(), item.stack_display.unwrap_or_default(), &self.cfg, lang),
            ItemKind::App => {
                let model = self.model();
                let windows = item
                    .windows
                    .iter()
                    .filter_map(|id| model.windows.iter().find(|w| w.id == *id))
                    .map(|w| WindowEntry { id: w.id, title: w.title.clone(), minimized: w.minimized, active: model.active == Some(w.id) })
                    .collect();
                let actions = item.app_id.as_deref().and_then(|a| self.index.get(a)).map(|e| e.actions.iter().map(|a| (a.id.clone(), a.name.clone())).collect()).unwrap_or_default();
                let pinned = item.app_id.as_ref().is_some_and(|a| model.pinned.contains(a));
                menu_builders::app_menu_items(&AppMenuData { app_id: item.app_id.clone(), windows, actions, pinned }, &self.cfg, lang)
            }
           ItemKind::Minimized => {
                if item.windows.len() > 1 {
                    let model = self.model();
                    let windows = item
                        .windows
                        .iter()
                        .filter_map(|id| model.windows.iter().find(|w| w.id == *id))
                        .map(|w| WindowEntry { id: w.id, title: w.title.clone(), minimized: w.minimized, active: model.active == Some(w.id) })
                        .collect();
                    menu_builders::app_menu_items(&AppMenuData { app_id: None, windows, actions: vec![], pinned: false }, &self.cfg, lang)
                } else {
                    match item.windows.first() {
                        Some(w) => menu_builders::minimized_menu_items(*w, &self.cfg, lang),
                        None => menu_builders::dock_global_menu_items(&self.cfg, lang),
                    }
                }
            }
            ItemKind::Trash => menu_builders::trash_menu_items(dockcraft_platform::trash::is_empty(), &self.cfg, lang),
        }
    }

    fn category_data(&self) -> Vec<CategoryData> {
        self.index
            .apps_by_category()
            .into_iter()
            .map(|(cat, apps)| CategoryData { label: cat.label(), apps: apps.iter().map(|e| AppEntryData { id: e.id.clone(), name: e.name.clone(), icon: e.icon.clone() }).collect() })
            .collect()
    }

    fn show_menu(&mut self, ctx: &egui::Context) {
        let Some(mut session) = self.menu.take() else { return };
        let dark = self.dark_mode(ctx);
        let pointer_down = ctx.input(|i| i.pointer.any_down()) || self.backend.any_pointer_button_down();
        let out = session.show(ctx, &mut self.icons, dark, pointer_down);
        if let Some(cmd) = out.command {
            self.run_menu_command(ctx, cmd);
        }
        if !out.close {
            self.menu = Some(session);
        }
    }
    fn show_stack(&mut self, ctx: &egui::Context) {
        let Some(mut popup) = self.stack_popup.take() else { return };
        let dark = self.dark_mode(ctx);
        let pointer_down = ctx.input(|i| i.pointer.any_down()) || self.backend.any_pointer_button_down();
        match popup.show(ctx, &*self.backend, &mut self.icons, dark, ctx.pixels_per_point(), pointer_down) {
            StackOutcome::Keep => self.stack_popup = Some(popup),
            StackOutcome::Close => {
                if ctx.input(|i| i.pointer.hover_pos().is_some()) {
                    self.ignore_next_stack_click = true;
                }
            }
            StackOutcome::OpenPath(path) => {
                if let Err(e) = launch::open_path(&path) {
                    tracing::warn!("ouverture depuis la pile « {} »: {e}", path.display());
                }
            }
        }
    }
    fn show_preview(&mut self, ctx: &egui::Context) {
        let Some(mut popup) = self.preview_popup.take() else { return };
        if self.menu.is_some() || self.stack_popup.is_some() || self.cfg.dock.hover_window_preview == HoverPreviewMode::Off {
            return;
        }
        let dark = self.dark_mode(ctx);
        let dock_icon_hovered = self.hovered.as_ref().is_some_and(|h| h.key == popup.item_key && !h.windows.is_empty());
        let pointer_down = ctx.input(|i| i.pointer.any_down()) || self.backend.any_pointer_button_down();
        match popup.show(ctx, &*self.backend, &mut self.icons, dark, ctx.pixels_per_point(), dock_icon_hovered, pointer_down) {

            PreviewOutcome::Keep => self.preview_popup = Some(popup),
            PreviewOutcome::Close => {}
            PreviewOutcome::Activate(w) => {
                if let Err(e) = self.backend.activate_window(w) {
                    tracing::warn!("activation de la fenêtre depuis l'aperçu: {e}");
                }
            }
            PreviewOutcome::CloseWindow(w) => {
                if let Err(e) = self.backend.close_window(w) {
                    tracing::warn!("fermeture de la fenêtre depuis l'aperçu: {e}");
                }
            }
        }
    }


    /// Modifie la configuration (appliquée tout de suite, sauvegardée avec le debounce habituel).
    fn edit_config(&mut self, ctx: &egui::Context, edit: impl FnOnce(&mut Config)) {
        let mut cfg = self.cfg.clone();
        edit(&mut cfg);
        self.set_config(ctx, cfg, true);
    }

    /// Écrit tout de suite les changements en attente (épingles, piles : « sauvegarde immédiate »).
    fn flush_config(&self) {
        if let Some(store) = &self.store {
            store.flush();
        }
    }

    fn run_menu_command(&mut self, ctx: &egui::Context, cmd: MenuCommand) {
        let warn = |what: &str, r: Result<(), String>| {
            if let Err(e) = r {
                tracing::warn!("{what}: {e}");
            }
        };
        match cmd {
            // ── menu global ──
            MenuCommand::ToggleMagnification => self.edit_config(ctx, |c| c.dock.magnification_enabled = !c.dock.magnification_enabled),
            MenuCommand::ToggleAutoHide => self.edit_config(ctx, |c| c.dock.hide_mode = if c.dock.hide_mode == HideMode::AlwaysVisible { HideMode::AutoHide } else { HideMode::AlwaysVisible }),
            MenuCommand::SetPosition(p) => self.edit_config(ctx, |c| c.dock.position = p),
            MenuCommand::ToggleMinimizeToApp => self.edit_config(ctx, |c| c.dock.minimize_to_app_icon = !c.dock.minimize_to_app_icon),
            MenuCommand::OpenPrefs => self.open_prefs(ctx, None),
            MenuCommand::ReloadConfig => self.reload_config(ctx),
            MenuCommand::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            // ── bouton « Applications » ──
            MenuCommand::OpenLauncher => self.launcher = Some(Launcher::new(&self.index)),
            MenuCommand::RefreshApps => {
                // Re-scan immédiat des répertoires .desktop (XDG, Flatpak, Snap), sans redémarrer.
                self.index.reload();
                self.layout_dirty = true;
                if self.launcher.is_some() {
                    self.launcher = Some(Launcher::new(&self.index));
                }
                tracing::info!("liste des applications rafraîchie ({} entrées)", self.index.entries().len());
            }
            MenuCommand::LaunchApp(id) => match self.index.get(&id) {
                Some(entry) => match launch::launch_entry(&entry, None, &[]) {
                    Ok(()) => {
                        self.bounce.insert(entry.id.clone(), (Instant::now(), true));
                    }
                    Err(e) => tracing::warn!("lancement de « {} »: {e}", entry.name),
                },
                None => tracing::warn!("{id} introuvable"),
            },
            // ── icône d'application ──
            MenuCommand::ActivateWindow(w) => warn("activation de la fenêtre", self.backend.activate_window(w).map_err(|e| e.to_string())),
            MenuCommand::LaunchAction { app_id, action } => match self.index.get(&app_id) {
                Some(entry) => match launch::launch_entry(&entry, Some(&action), &[]) {
                    Ok(()) => {
                        self.bounce.insert(app_id, (Instant::now(), true));
                    }
                    Err(e) => tracing::warn!("action « {action} » de {}: {e}", entry.name),
                },
                None => tracing::warn!("{app_id} introuvable"),
            },
            MenuCommand::SetPinned { app_id, pinned } => {
                if !app_id.is_empty() {
                    {
                        let mut model = self.model();
                        if pinned {
                            model.pin(&app_id);
                        } else {
                            model.unpin(&app_id);
                        }
                    }
                    self.persist_pins(ctx);
                    self.flush_config();
                }
            }

            MenuCommand::AddStack => {
                let tx = self.folder_pick_tx.clone();
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    if let Some(folder) = pick_folder_dialog() {
                        let _ = tx.send(folder);
                        ctx.request_repaint();
                    }
                });
            }

            MenuCommand::MinimizeWindows(ids) => ids.into_iter().for_each(|w| warn("réduction de la fenêtre", self.backend.minimize_window(w).map_err(|e| e.to_string()))),
            // `_NET_CLOSE_WINDOW` : fermeture « polie » par le WM (l'appli peut demander confirmation).
            MenuCommand::CloseWindows(ids) => ids.into_iter().for_each(|w| warn("fermeture de la fenêtre", self.backend.close_window(w).map_err(|e| e.to_string()))),
            // ── zone 3 ──

            MenuCommand::SetStackDisplay { key, display } => {
                self.edit_config(ctx, |c| {
                    if let Some(s) = c.stacks.iter_mut().find(|s| format!("stack:{}", s.path) == key) {
                        s.display = display;
                    }
                });
                self.flush_config();
                self.stack_popup = None;
            }

            MenuCommand::CloseWindow(w) => warn("fermeture de la fenêtre", self.backend.close_window(w).map_err(|e| e.to_string())),
            MenuCommand::OpenFolder(path) => warn("ouverture du dossier", launch::open_path(&path).map_err(|e| e.to_string())),
            MenuCommand::RemoveStack(key) => {
                self.edit_config(ctx, |c| c.stacks.retain(|s| format!("stack:{}", s.path) != key));
                self.flush_config();
            }
            MenuCommand::OpenTrash => warn("ouverture de la corbeille", launch::open_trash().map_err(|e| e.to_string())),
            MenuCommand::EmptyTrash => {
                // Peut être long (gros fichiers) : hors du thread UI ; l'icône est réévaluée ensuite.
                let (ctx, flag) = (ctx.clone(), Arc::clone(&self.trash_refresh));
                std::thread::spawn(move || {
                    if let Err(e) = dockcraft_platform::trash::empty() {
                        tracing::warn!("vidage de la corbeille: {e}");
                    }
                    flag.store(true, Ordering::Release);
                    ctx.request_repaint();
                });
            }
        }
        self.layout_dirty = true;
    }

    fn show_prefs(&mut self, ctx: &egui::Context) {
        if self.prefs.as_ref().is_some_and(PrefsWindow::closed) {
            self.prefs = None;
        }
        if let Some(p) = &self.prefs {
            p.show(ctx); // sans cet appel, la fenêtre se ferme : aucune ressource tant qu'elle est fermée
        }
    }

    fn show_launcher(&mut self, ctx: &egui::Context) {
        let Some(mut launcher) = self.launcher.take() else { return };
        let dark = self.dark_mode(ctx);
        let lang = self.cfg.dock.language;
        match launcher.show(ctx, &*self.backend,&mut self.icons, dark, self.monitor, ctx.pixels_per_point(), lang) {
            Outcome::Keep => self.launcher = Some(launcher),
            Outcome::Close => {
                self.launcher_closed_at = Some(Instant::now());
            }
            Outcome::Launch(entry) => match launch::launch_entry(&entry, None, &[]) {
                Ok(()) => {
                    self.bounce.insert(entry.id.clone(), (Instant::now(), true));
                }
                Err(e) => tracing::warn!("lancement de « {} »: {e}", entry.name),
            },
        }
    }

    // ── actions ─────────────────────────────────────────────────────────────
    fn click(&mut self, ctx: &egui::Context, item: &DockItem) {
        let result: Result<(), String> = match item.kind {
            ItemKind::Launcher => match dockcraft_platform::split_command(&self.cfg.dock.launcher_command) {
                // Pas de commande configurée : lanceur intégré (bascule ouvert/fermé).
                cmd if cmd.is_empty() => {
                    if self.launcher.is_some() {
                        self.launcher = None;
                        self.launcher_closed_at = Some(Instant::now());
                    } else if self.launcher_closed_at.take().is_none_or(|t| t.elapsed() > Duration::from_millis(250)) {
                        self.launcher = Some(Launcher::new(&self.index));
                    }
                    Ok(())
                }
                cmd => launch::spawn_detached(&cmd).map_err(|e| e.to_string()),
            },

            // Application en arrière-plan (systray) sans fenêtre : un clic la relance.
            // On évite le log d'erreur si l'item n'a pas d'app_id associé.
            ItemKind::App if item.windows.is_empty() => {
                item.app_id.as_deref().map_or(Ok(()), |id| self.launch_app(&item, &[]))
            }
            ItemKind::App | ItemKind::Minimized => {
                use dockcraft_core::config::ActiveClickAction;
                let action = self.cfg.dock.active_click_action;
                let (active_win, visible_wins) = {
                    let model = self.model();
                    let active_in_item = model.active.filter(|a| item.windows.contains(a));
                    let visible: Vec<_> = item
                        .windows
                        .iter()
                        .copied()
                        .filter(|id| model.windows.iter().any(|w| w.id == *id && !w.minimized))
                        .collect();
                    (active_in_item, visible)
                };

                if item.kind == ItemKind::App && active_win.is_some() && !visible_wins.is_empty() {
                    match action {
                        ActiveClickAction::MinimizeAll => {
                            for w in visible_wins {
                                let _ = self.backend.minimize_window(w);
                            }
                            Ok(())
                        }
                        ActiveClickAction::MinimizeActive if visible_wins.len() == 1 => {
                            self.backend.minimize_window(visible_wins[0]).map_err(|e| e.to_string())
                        }
                        ActiveClickAction::MinimizeActive if item.windows.len() > 1 => {
                            let target = self.model().next_window(&item.windows);
                            target.map_or(Ok(()), |w| self.backend.activate_window(w).map_err(|e| e.to_string()))
                        }
                        _ => {
                            let target = self.model().next_window(&item.windows);
                            target.map_or(Ok(()), |w| self.backend.activate_window(w).map_err(|e| e.to_string()))
                        }
                    }
                } else {
                    // Plusieurs fenêtres : rotation ; une seule : activation (désiconifie si besoin).
                    let target = self.model().next_window(&item.windows);
                    target.map_or(Ok(()), |w| self.backend.activate_window(w).map_err(|e| e.to_string()))
                }
            }



            ItemKind::Stack => item.folder.as_deref().map_or(Ok(()), |p| launch::open_path(p).map_err(|e| e.to_string())),
            ItemKind::Trash => launch::open_trash().map_err(|e| e.to_string()),
        };
        if let Err(e) = result {
            tracing::warn!("action sur « {} »: {e}", item.label);
        }
    }

    fn launch_app(&mut self, item: &DockItem, files: &[PathBuf]) -> Result<(), String> {
        let id = item.app_id.as_deref().ok_or("application sans fichier .desktop")?;
        let entry = self.index.get(id).ok_or_else(|| format!("{id} introuvable"))?;
        launch::launch_entry(&entry, None, files).map_err(|e| e.to_string())?;
        self.bounce.insert(id.to_owned(), (Instant::now(), true));
        Ok(())
    }

    // ── masquage intelligent ────────────────────────────────────────────────

    /// La fenêtre active chevauche-t-elle la bande du Dock (px absolus) ?
    fn active_overlaps_dock(&self, ppp: f32) -> bool {
        let (Some(a), Some(g)) = (self.active_rect, self.win_geom) else { return false };
        let m = &self.metrics;
        let t = ((m.margin + m.shelf) * ppp).ceil() as i32;
        let (s0, s1) = ((self.strip_extent.0 * ppp) as i32, (self.strip_extent.1 * ppp) as i32);
        let len = (s1 - s0).max(0) as u32;
        let band = match self.cfg.dock.position {
            DockPosition::Top => PxRect::new(g.x + s0, g.y, len, t as u32),
            DockPosition::Bottom => PxRect::new(g.x + s0, g.y + g.h as i32 - t, len, t as u32),
            DockPosition::Left => PxRect::new(g.x, g.y + s0, t as u32, len),
            DockPosition::Right => PxRect::new(g.x + g.w as i32 - t, g.y + s0, t as u32, len),
        };

        a.intersects(&band)
    }

    fn schedule_wakes(&self, ctx: &egui::Context, now: Instant) {
        if self.visibility.animating() {
            ctx.request_repaint_after(Duration::from_millis(8));
        } else if let Some(d) = self.visibility.next_wake(now, Duration::from_millis(self.cfg.dock.reveal_delay_ms)) {
            ctx.request_repaint_after(d);
        }
    }

    // ── dessin ──────────────────────────────────────────────────────────────

    fn dark_mode(&self, ctx: &egui::Context) -> bool {
        match self.cfg.dock.theme {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::Auto => ctx.theme() == egui::Theme::Dark,
        }
    }

    fn paint(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let ppp = ctx.pixels_per_point();
        let m = self.metrics;
        let pos = self.cfg.dock.position;
        let base = Frame { win: ui.max_rect(), edge: pos, offset: 0.0 };
        let pal = palette(self.dark_mode(&ctx), self.cfg.dock.opacity);
        let stroke_w = 1.0 / ppp.max(1.0);

        let layout = std::mem::take(&mut self.layout);
        let slots = layout.slots(self.cfg.dock.strict_zones);

         // 1. Calcul adaptatif de la taille (palier 1 : regroupement Zone 3 ; palier 2 : réduction jusqu'à 24 px ; palier 3 : défilement molette).
        const MIN_ICON_SIZE: f32 = 24.0;
        let avail_len = (base.main_len() - 2.0 * m.margin - m.grow).max(64.0);
        let cap = ((avail_len - 2.0 * m.pad) / (m.icon + m.gap)).floor().max(4.0) as usize;
        if self.max_dock_items != Some(cap) {
            self.max_dock_items = Some(cap);
            self.layout_dirty = true;
        }

        let raw_strip: Vec<StripItem> = slots
            .iter()
            .map(|s| match s {
                Slot::Item(_) => StripItem { size: m.icon, gap_after: m.gap },
                Slot::Separator => StripItem { size: 1.0, gap_after: m.gap },
            })
            .collect();
        let raw_shelf_len = magnify::unmagnified_length(&raw_strip) + 2.0 * m.pad;
        let min_scale = (MIN_ICON_SIZE / m.icon.max(MIN_ICON_SIZE)).min(1.0);
        let fit_scale = if raw_shelf_len > avail_len { (avail_len / raw_shelf_len).clamp(min_scale, 1.0) } else { 1.0 };

        let eff_icon = m.icon * fit_scale;
        let eff_gap = m.gap * fit_scale;
        let eff_pad = m.pad * fit_scale;
        let eff_shelf = eff_icon + 2.0 * eff_pad;
        let eff_grow = if self.cfg.dock.magnification_enabled { eff_icon * (self.cfg.dock.magnification_scale - 1.0) } else { 0.0 };

        let strip: Vec<StripItem> = slots
            .iter()
            .map(|s| match s {
                Slot::Item(_) => StripItem { size: eff_icon, gap_after: eff_gap },
                Slot::Separator => StripItem { size: 1.0, gap_after: eff_gap },
            })
            .collect();
        let length = magnify::unmagnified_length(&strip);
        let max_scroll = ((length + 2.0 * eff_pad) - avail_len).max(0.0);
        if max_scroll == 0.0 {
            self.scroll_offset = 0.0;
        }
        if (ui.max_rect().size() - self.content).length() > 0.5 {
            self.content = ui.max_rect().size();
            self.geom_polls = self.geom_polls.max(15);
        }


        // 2. Horloge et zone du curseur.
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32().min(0.1);
        self.last_tick = now;
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        let reach = m.margin + m.shelf + m.grow;
        let hide_mode = self.cfg.dock.hide_mode;
        let dock_open = hide_mode == HideMode::AlwaysVisible || self.visibility.is_revealed() || self.visibility.value() > 0.02;
        let zone = match pointer {
            Some(p) if dock_open => {
                if base.cross_of(p) <= reach { Zone::Dock } else { Zone::Away }
            }
            Some(p) if base.cross_of(p) <= EDGE_PX / ppp => Zone::Edge,
            _ => Zone::Away,
        };

        if tracing::enabled!(tracing::Level::DEBUG) && pointer.is_some() != self.last_pointer_seen {
            self.last_pointer_seen = pointer.is_some();
            tracing::debug!("curseur {} la fenêtre du Dock (zone {zone:?}, visibilité {:.2})", if pointer.is_some() { "entre dans" } else { "quitte" }, self.visibility.value());
        }

        // 3. Masquage : machine à états (délai de réapparition, esquive de la fenêtre active…).
        let overlaps = hide_mode == HideMode::IntelligentDodge && self.active_overlaps_dock(ppp);
         let force = self.launcher.is_some() || self.menu.is_some() || self.stack_popup.is_some() || self.preview_popup.is_some();
        self.visibility.update(now, dt, &Inputs { mode: hide_mode, reveal_delay: Duration::from_millis(self.cfg.dock.reveal_delay_ms), overlaps_active_window: overlaps, zone, force_visible: force });
         if self.visibility.value() <= 0.001 {
            // Entièrement masqué : seule la bande de contact sous le Dock réel reçoit le curseur.
            let (s0, s1) = if self.strip_extent.1 > self.strip_extent.0 {
                (self.strip_extent.0.max(0.0), self.strip_extent.1.min(base.main_len()))
            } else {
                (0.0, base.main_len())
            };
            let strip_rect = base.rect((s0, s1), (0.0, EDGE_PX / ppp));
            let was_empty_or_different = self.last_region.as_ref().is_none_or(|r| r.first().is_none_or(|first| first.h > EDGE_PX.ceil() as u32 + 2 && first.w > EDGE_PX.ceil() as u32 + 2));
            self.update_input_region(strip_rect, ppp);
            if was_empty_or_different {
                if let Some(win) = self.native {
                    let _ = self.backend.setup_dock_window(win, self.cfg.dock.position);
                }
            }
            self.layout = layout;
            self.schedule_wakes(&ctx, now);
            return;
        }

        let v = self.visibility.value();
        let eased = v * v * (3.0 - 2.0 * v);
        let fr = Frame { offset: (1.0 - eased) * (m.margin + m.shelf + m.grow + 12.0), ..base };

        // 4. Intensité animée : montée rapide à l'entrée, descente douce à la sortie.
        let inside = pointer.filter(|_| zone == Zone::Dock && v > 0.6);
        if let Some(p) = inside {
            self.last_cursor_main = fr.main_of(p);
        }
        if inside.is_some() && self.intensity == 0.0 {
            // Entrée du curseur : re-mesure la fenêtre (le WM a pu la déplacer depuis le placement).
            self.geom_polls = self.geom_polls.max(3);
        }
        let target = if inside.is_some() && self.cfg.dock.magnification_enabled { 1.0 } else { 0.0 };
        let tau = if target > self.intensity { MAGNIFY_ENTER_MS } else { MAGNIFY_LEAVE_MS } / 1000.0;
        self.intensity += (target - self.intensity) * (1.0 - (-dt / tau).exp());
        if (target - self.intensity).abs() < 0.004 {
            self.intensity = target;
        }

        // Défilement fluide à la molette si le plancher de 24 px est atteint et que la barre déborde encore.
        if max_scroll > 0.0 && inside.is_some() {
            let wheel = ctx.input(|i| i.smooth_scroll_delta.y + i.smooth_scroll_delta.x);
            if wheel.abs() > 0.0 {
                self.scroll_offset = (self.scroll_offset + wheel).clamp(-max_scroll / 2.0, max_scroll / 2.0);
            }
        }
        let origin = self.strip_center(ppp, &base) - length / 2.0 + self.scroll_offset;
        self.strip_extent = (origin - eff_pad, origin + length + eff_pad);

        // 5. Magnification gaussienne.
        let params = MagnifyParams {
            max_scale: if self.cfg.dock.magnification_enabled { self.cfg.dock.magnification_scale } else { 1.0 },
            sigma: self.cfg.dock.magnification_sigma * (eff_icon + eff_gap),
            intensity: self.intensity,
        };
        let cursor = (self.intensity > 0.0).then_some(self.last_cursor_main);
        let strip_layout = magnify::layout_strip(&strip, origin, cursor, &params);

        // 6. Socle « verre » (borné à l'écran en cas de défilement).
        let (vis_start, vis_end) = if max_scroll > 0.0 {
            (m.margin, base.main_len() - m.margin)
        } else {
            (strip_layout.start - eff_pad, strip_layout.end + eff_pad)
        };
        let shelf = fr.rect((vis_start, vis_end), (m.margin, m.margin + eff_shelf));
        let painter = ui.painter();
        let radius = CornerRadius::from(self.cfg.dock.corner_radius * fit_scale.max(0.75));
        painter.rect(shelf, radius, pal.shelf_fill, Stroke::new(stroke_w, pal.shelf_border), StrokeKind::Inside);
        painter.rect_stroke(shelf.shrink(stroke_w * 2.0), radius, Stroke::new(stroke_w, pal.shelf_highlight), StrokeKind::Inside);

        // 7. Fond du Dock : reçoit le clic droit (marges, socle).
        let bg_rect = fr.rect(((vis_start - eff_gap).max(0.0), (vis_end + eff_gap).min(base.main_len())), (0.0, m.margin + eff_shelf));
        let bg = ui.interact(bg_rect, ui.scope_id().with("dock-bg"), Sense::click());
        let mut menu_request: Option<(MenuTarget, egui::Pos2)> = bg.secondary_clicked().then(|| bg.interact_pointer_pos()).flatten().map(|p| (MenuTarget::Global, p));

        // 8. Icônes, séparateurs, indicateurs.
        let icon_cross = m.margin + m.pad;
        let tex_px = (m.icon * params.max_scale * ppp).ceil() as u32;
        let mut hovered: Option<DockItem> = None;
        let mut clicked: Option<(DockItem, Rect)> = None;
        let mut label: Option<(String, Rect)> = None;
        let mut hovered_windows: Vec<dockcraft_core::WindowId> = Vec::new();
        let mut separators: Vec<(usize, Rect)> = Vec::new();
        let mut first_bounce_done: Vec<String> = Vec::new();

        for (si, (slot, span)) in slots.iter().zip(&strip_layout.spans).enumerate() {
            match slot {
                Slot::Separator => {
                    let c = span.center();
                    painter.line_segment([fr.pos(c, icon_cross), fr.pos(c, icon_cross + m.icon)], Stroke::new(stroke_w, pal.separator));
                    separators.push((si, fr.rect((c - 7.0, c + 7.0), (0.0, m.margin + m.shelf))));
                }
                Slot::Item(item) => {
                    // Rebond (lancement ou `--bounce`).
                    let lift = item.app_id.as_ref().and_then(|a| self.bounce.get(a)).map_or(0.0, |(t0, stop_when_running)| {
                        let elapsed = t0.elapsed().as_secs_f32();
                        if *stop_when_running && item.running && elapsed > 0.4 {
                            first_bounce_done.push(item.app_id.clone().unwrap_or_default());
                            0.0
                        } else {
                            bounce_offset(elapsed, m.icon * 0.45, BOUNCE_SECONDS)
                        }
                    });
                    let is_dragged = item.app_id.as_ref().is_some_and(|a| self.drag_pinned.as_deref() == Some(a.as_str()));
                    let mut rect = fr.rect((span.start, span.end()), (icon_cross + lift, icon_cross + lift + span.size));
                    if is_dragged {
                        if let Some(p) = pointer {
                            let delta = fr.main_of(p) - span.center();
                            rect = if pos.is_horizontal() { rect.translate(vec2(delta, -4.0)) } else { rect.translate(vec2(4.0, delta)) };
                        }
                    }

                    let tint = if is_dragged { Color32::from_white_alpha(200) } else { Color32::WHITE };
                    match self.icons.texture(&item.icon, tex_px) {
                        Some(tex) => {
                            painter.image(tex, rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), tint);
                        }
                        None => {
                            painter.rect_filled(rect.shrink(rect.width() * 0.06), CornerRadius::from(rect.width() * 0.22), pal.placeholder);
                            let initial = item.label.chars().next().unwrap_or('?').to_uppercase().to_string();
                            painter.text(rect.center(), Align2::CENTER_CENTER, initial, FontId::proportional(rect.width() * 0.5), pal.label_fg);
                        }
                    }

                    // Point lumineux sous l'icône (plus marqué pour l'application active).
                    if item.running && self.cfg.dock.show_active_dots && !is_dragged {
                        let (color, r) = if item.active { (pal.dot_active, 2.6) } else { (pal.dot, 2.0) };
                        painter.circle_filled(fr.pos(span.center(), m.margin + m.pad * 0.5), r, color);
                    }
                    // Pastille de notification.
                    if item.badge > 0 && self.cfg.dock.show_badges {
                        let r = (span.size * 0.2).max(8.0);
                        let c = rect.right_top() + vec2(-r * 0.35, r * 0.35);
                        painter.circle_filled(c, r, pal.badge_bg);
                        painter.text(c, Align2::CENTER_CENTER, item.badge.min(99).to_string(), FontId::proportional(r * 1.15), pal.badge_fg);
                    }

                    // Zone interactive : clic + glisser-déposer pour les applications épinglées.
                    let hit = fr.rect((span.start - eff_gap / 2.0, span.end() + eff_gap / 2.0), (0.0, icon_cross + lift + span.size));
                    let is_pinnable_slot = item.key.starts_with("app:") && item.app_id.is_some();
                    let sense = if is_pinnable_slot { Sense::click_and_drag() } else { Sense::click() };
                    let resp = ui.interact(hit, ui.scope_id().with(&item.key), sense);

                    if is_pinnable_slot {
                        if resp.drag_started() {
                            self.drag_pinned = item.app_id.clone();
                        }
                        if let (Some(drag_id), Some(p)) = (&self.drag_pinned, pointer) {
                            let cursor_main = fr.main_of(p);
                            if cursor_main >= span.start && cursor_main <= span.end() {
                                if let Some(target_id) = &item.app_id {
                                    if drag_id != target_id {
                                        let moved = {
                                            let mut model = self.model();
                                            let from = model.pinned.iter().position(|x| x == drag_id);
                                            let to = model.pinned.iter().position(|x| x == target_id);
                                            if let (Some(f), Some(t)) = (from, to) {
                                                model.move_pinned(f, t);
                                                true
                                            } else {
                                                false
                                            }
                                        };
                                        if moved {
                                            self.layout_dirty = true;
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if resp.hovered() && self.drag_pinned.is_none() {
                        hovered = Some((*item).clone());
                        label = Some((item.label.clone(), rect));
                        hovered_windows = item.windows.clone();
                    }
                    if resp.clicked() && self.drag_pinned.is_none() {
                        clicked = Some(((*item).clone(), rect));
                    }

                    // Clic droit : le menu dépend de l'élément survolé (icône d'app, lanceur, zone 3…).
                    if resp.secondary_clicked() && self.drag_pinned.is_none() {
                        if let Some(p) = resp.interact_pointer_pos() {
                            menu_request = Some((MenuTarget::Item((*item).clone()), p));
                        }
                    }
}
                
            }
        }

        // Séparateurs : ajoutés *après* les icônes pour l'emporter sur leurs zones voisines.
        for (si, rect) in separators {
            let resp = ui.interact(rect, ui.scope_id().with(("sep", si)), Sense::click());
            if resp.secondary_clicked() {
                if let Some(p) = resp.interact_pointer_pos() {
                    menu_request = Some((MenuTarget::Global, p)); // trait séparateur : menu global direct
                }
            }
        }

         // 9. Aperçu au survol (Désactivé = étiquette macOS simple ; Liste / Miniatures = popup interactif).
        let preview_mode = self.cfg.dock.hover_window_preview;
        if let (true, Some(hov), Some((text, rect))) = (self.menu.is_none() && self.stack_popup.is_none(), hovered.as_ref(), label) {
            if preview_mode != HoverPreviewMode::Off && !hovered_windows.is_empty() {
                let items: Vec<PreviewWindowItem> = {
                    let model = self.model();
                    hovered_windows
                        .iter()
                        .filter_map(|id| model.windows.iter().find(|w| w.id == *id))
                        .map(|w| PreviewWindowItem {
                            id: w.id,
                            title: w.title.clone(),
                            minimized: w.minimized,
                            active: model.active == Some(w.id),
                        })
                        .collect()
                };
                if !items.is_empty() {
                    let origin = self.win_geom.or(self.wanted_rect).map_or(Vec2::ZERO, |g| vec2(g.x as f32, g.y as f32) / ppp);
                    let inner = m.margin + eff_shelf;
                    let local_anchor = match pos {
                        DockPosition::Top => pos2(rect.center().x, inner),
                        DockPosition::Bottom => pos2(rect.center().x, self.content.y - inner),
                        DockPosition::Left => pos2(inner, rect.center().y),
                        DockPosition::Right => pos2(self.content.x - inner, rect.center().y),
                    };
                    let mon = self.monitor;
                    let monitor = Rect::from_min_size(pos2(mon.x as f32 / ppp, mon.y as f32 / ppp), vec2(mon.w as f32 / ppp, mon.h as f32 / ppp));
                    let anchor = local_anchor + origin;
                    match &mut self.preview_popup {
                        Some(p) if p.item_key == hov.key && p.mode == preview_mode => {
                            p.update_target(items, anchor);
                        }
                        _ => {
                            self.preview_popup = Some(WindowPreviewPopup::new(
                                hov.key.clone(),
                                text,
                                preview_mode,
                                items,
                                anchor,
                                pos,
                                monitor,
                            ));
                        }
                    }
                }
            } else if self.cfg.dock.show_labels {
                let galley = painter.layout_no_wrap(text, FontId::proportional(13.0), pal.label_fg);
                let size = vec2(galley.size().x + 16.0, galley.size().y + 8.0);
                let anchor = match pos {
                    DockPosition::Top => pos2(rect.center().x, rect.bottom() + 6.0 + size.y / 2.0),
                    DockPosition::Bottom => pos2(rect.center().x, rect.top() - 6.0 - size.y / 2.0),
                    DockPosition::Left => pos2(rect.right() + 8.0 + size.x / 2.0, rect.center().y),
                    DockPosition::Right => pos2(rect.left() - 8.0 - size.x / 2.0, rect.center().y),
                };
                let mut bubble = Rect::from_center_size(anchor, size);
                let dx = (fr.win.left() - bubble.left()).max(0.0) - (bubble.right() - fr.win.right()).max(0.0);
                let dy = (fr.win.top() - bubble.top()).max(0.0) - (bubble.bottom() - fr.win.bottom()).max(0.0);
                bubble = bubble.translate(vec2(dx, dy));
                painter.rect(bubble, CornerRadius::from(7.0), pal.label_bg, Stroke::new(stroke_w, pal.shelf_border), StrokeKind::Inside);
                painter.galley(pos2(bubble.left() + 8.0, bubble.top() + 4.0), galley, pal.label_fg);
            }
        }


        // 10. Région cliquable : le reste de la fenêtre (transparent) laisse passer les clics.
        let reach_out = if self.intensity > 0.01 || inside.is_some() { m.margin + eff_shelf + eff_grow + eff_icon * 0.5 } else { m.margin + eff_shelf };
        let region = fr.rect(((vis_start - 4.0).max(0.0), (vis_end + 4.0).min(base.main_len())), (0.0, reach_out + fr.offset));
        self.update_input_region(region, ppp);

        // 11. Fichiers déposés sur une icône → ouverts avec cette application.
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());

        // Rendre l'état (le layout a été « emprunté » pendant le dessin).
        self.layout = layout;
        for app in first_bounce_done {
            self.bounce.remove(&app);
            // Passe au premier plan la fenêtre nouvellement ouverte (contourne l'anti-vol de focus X11/Muffin).
            let target = self.model().windows.iter().find(|w| w.app_id.as_deref() == Some(app.as_str())).map(|w| w.id);
            if let Some(w) = target {
                let _ = self.backend.activate_window(w);
            }
        }

        self.bounce.retain(|_, (t0, _)| t0.elapsed().as_secs_f32() < BOUNCE_SECONDS);

        if !dropped.is_empty() {
            let (dirs, files): (Vec<PathBuf>, Vec<PathBuf>) = dropped.into_iter().partition(|p| p.is_dir());
            for dir in dirs {
                self.add_stack_folder(&ctx, dir);
            }
            if !files.is_empty() {
                if let Some(item) = self.hovered.clone().filter(|i| i.kind == ItemKind::App) {
                    if let Some(id) = item.app_id.as_deref() {
                        if let Err(e) = self.launch_app(&item, &files) {
                            tracing::warn!("ouverture de fichiers avec « {} »: {e}", item.label);
                        }
                    }
                }
            }
        }

        if let Some((item, rect)) = clicked {
            if item.kind == ItemKind::Stack {
                if self.ignore_next_stack_click {
                    self.ignore_next_stack_click = false;
                } else if self.stack_popup.is_some() {
                    self.stack_popup = None;
                } else if let Some(folder) = item.folder.clone() {
                    let origin = self.win_geom.or(self.wanted_rect).map_or(Vec2::ZERO, |g| vec2(g.x as f32, g.y as f32) / ppp);
                    let inner = m.margin + eff_shelf;
                    let local_anchor = match pos {
                        DockPosition::Top => pos2(rect.center().x, inner),
                        DockPosition::Bottom => pos2(rect.center().x, self.content.y - inner),
                        DockPosition::Left => pos2(inner, rect.center().y),
                        DockPosition::Right => pos2(self.content.x - inner, rect.center().y),
                    };

                    let mon = self.monitor;
                    let monitor = Rect::from_min_size(pos2(mon.x as f32 / ppp, mon.y as f32 / ppp), vec2(mon.w as f32 / ppp, mon.h as f32 / ppp));
                    self.stack_popup = Some(StackPopup::new(folder, item.label.clone(), item.stack_display.unwrap_or_default(), local_anchor + origin, pos, monitor, self.cfg.dock.language));
                }

            } else {
                    self.click(&ctx, &item);
            }
        }

        if let Some((target, p)) = menu_request {
            self.open_context_menu(ppp, p, target);
        }
        // Fin du glisser-déposer : enregistre immédiatement le nouvel ordre des épingles dans config.toml.
        if self.drag_pinned.is_some() && !ctx.input(|i| i.pointer.primary_down()) {
            self.drag_pinned = None;
            self.persist_pins(&ctx);
            self.flush_config();
        }

        self.hovered = hovered;

        // Animations : repeindre tant que quelque chose bouge.
        if self.intensity > 0.0 && self.intensity < 1.0 || !self.bounce.is_empty() || self.hovered.is_some() {
            ctx.request_repaint_after(Duration::from_millis(8));
        }
        self.schedule_wakes(&ctx, now);
    }

    fn update_input_region(&mut self, region: Rect, ppp: f32) {
        let Some(win) = self.native else { return };
        let px = PxRect::new((region.min.x * ppp).floor() as i32, (region.min.y * ppp).floor() as i32, (region.width() * ppp).ceil() as u32, (region.height() * ppp).ceil() as u32);
        let rects = vec![px];
        if self.last_region.as_ref() != Some(&rects) {
            if let Err(e) = self.backend.set_input_region(win, Some(&rects)) {
                tracing::warn!("région d'entrée: {e}");
            }
            self.last_region = Some(rects);
        }
    }
}

impl eframe::App for DockApp {
    /// Logique hors dessin : fenêtre native, événements du bureau, de config.toml et des préférences,
    /// géométrie (placement + struts), layout.
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.bind_native_window(frame);
        self.poll_geometry(ctx);
        self.drain_events(ctx);
        self.drain_config_events(ctx);
        while let Ok(folder) = self.folder_pick_rx.try_recv() {
            self.add_stack_folder(ctx, folder);
        }

        if let Some(changed) = self.prefs.as_ref().and_then(PrefsWindow::take_changed) {
            self.set_config(ctx, changed, true); // changement fait dans les préférences : appliqué puis sauvegardé
        }
        self.icons.poll(ctx);
        let ppp = ctx.pixels_per_point();
        if self.need_place || (ppp - self.placed_ppp).abs() > f32::EPSILON {
            self.apply_geometry(ctx, ppp);
        }
        if self.trash_refresh.swap(false, Ordering::AcqRel) {
            self.layout_dirty = true;
        }
        if self.layout_dirty {
            self.layout_dirty = false;
            let live_ids: std::collections::HashSet<_> = self.model().windows.iter().map(|w| w.id).collect();
            self.icons.retain_windows(&live_ids);
            self.model().trash_full = !dockcraft_platform::trash::is_empty();
            let lang = self.cfg.dock.language;
            let layout = self.model().build_layout_with_capacity(&self.cfg, &*self.index, self.max_dock_items, lang);
            self.layout = layout;
        }

    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.paint(ui);
        let ctx = ui.ctx().clone();
        self.show_launcher(&ctx);
        self.show_menu(&ctx);
        self.show_stack(&ctx);
        self.show_preview(&ctx);
        self.show_prefs(&ctx);
    }


    
    /// Fond totalement transparent : seul ce que `paint` dessine est visible.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }
}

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

/// Ouvre la fenêtre du Dock et bloque jusqu'à sa fermeture.
pub fn run(args: RunArgs) -> Result<(), UiError> {
    let m = Metrics::new(&args.config);
    let screen = args.backend.screen_info()?;
    // Taille et position initiales (ppp supposé = 1) : corrigées dès la première image par `apply_geometry`.
    let mon = select_monitor(&screen, args.config.dock.monitor_index).rect;
    let r = window_rect(args.config.dock.position, &m, mon, 1.0);

    let app_icon = image::load_from_memory(include_bytes!("../../../assets/dockcraft.png"))
        .ok()
        .map(|img| {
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
        // wgpu n'est que le moteur de secours (glow est le défaut) : on le fait peser le moins possible.
        #[cfg(feature = "wgpu")]
        wgpu_options: crate::wgpu_light::configuration(),
        ..Default::default()
    };

    eframe::run_native("DockCraft", options, Box::new(move |cc| Ok(Box::new(DockApp::new(cc, args)?)))).map_err(|e| match e {
        // Erreur remontée par `DockApp::new` (notre code), pas par le moteur de rendu.
        eframe::Error::AppCreation(inner) => UiError::App(inner.to_string()),
        other => UiError::Gui(other.to_string()),
    })
}

fn pick_folder_dialog() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let script = "Add-Type -AssemblyName System.Windows.Forms; $f = New-Object System.Windows.Forms.FolderBrowserDialog; $f.Description = 'Choisir un dossier à ajouter au Dock'; if ($f.ShowDialog() -eq 'OK') { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; Write-Output $f.SelectedPath }";
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-STA", "-Command", script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        return (!s.is_empty()).then(|| PathBuf::from(s));
    }
    #[cfg(not(windows))]
    {
        for (bin, args) in [
            ("zenity", vec!["--file-selection", "--directory", "--title=Ajouter un dossier au Dock"]),
            ("kdialog", vec!["--getexistingdirectory", "."]),
        ] {
            if let Ok(out) = std::process::Command::new(bin).args(&args).output() {
                if out.status.success() {
                    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                    if !s.is_empty() {
                        return Some(PathBuf::from(s));
                    }
                }
            }
        }
        None
    }
}
