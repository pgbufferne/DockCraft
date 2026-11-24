//! Application egui : barre transparente, magnification gaussienne, interactions de base.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use dockcraft_core::{
    AppCatalog, Config, DockItem, DockLayout, DockModel, DockPosition, ItemKind, PxRect,
    config::RenderBackend,
    ipc::{Command, RpcError, transport},
    magnify::{self, MagnifyParams, StripItem},
    model::Slot,
};
use dockcraft_platform::{
    BackendError, BackendEvent, DesktopBackend, DesktopIndex, MonitorInfo, ScreenInfo, StrutReservation, WakeFn, launch,
};
use egui::{Align2, Color32, CornerRadius, FontId, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde_json::{Value, json};

use crate::{
    icons::IconLoader,
    launcher::{Launcher, Outcome},
    render::{Frame, bounce_offset, palette},
};

#[derive(Debug, thiserror::Error)]
pub enum UiError {
    #[error("interface graphique: {0}")]
    Gui(String),
    #[error(transparent)]
    Backend(#[from] BackendError),
}

pub struct RunArgs {
    pub config_path: PathBuf,
    pub config: Config,
    pub backend: Arc<dyn DesktopBackend>,
    pub index: Arc<DesktopIndex>,
    /// `None` : pas de serveur IPC.
    pub socket_path: Option<PathBuf>,
}

// ───────────────────────────── métriques ─────────────────────────────

/// Toutes les longueurs sont en points logiques ; la conversion en pixels se fait au dernier moment.
#[derive(Debug, Clone, Copy)]
struct Metrics {
    icon: f32,
    gap: f32,
    pad: f32,
    margin: f32,
    /// Épaisseur du socle.
    shelf: f32,
    /// Dépassement maximal des icônes agrandies au-delà du socle.
    grow: f32,
    /// Hauteur réservée aux rebonds et à l'étiquette.
    extra: f32,
}

impl Metrics {
    fn new(cfg: &Config) -> Self {
        let icon = cfg.dock.icon_size;
        let shelf = icon + 2.0 * cfg.dock.padding;
        let grow = if cfg.magnification.enabled { icon * (cfg.magnification.factor - 1.0) } else { 0.0 };
        let label = if cfg.appearance.show_labels { 34.0 } else { 0.0 };
        Self { icon, gap: cfg.dock.spacing, pad: cfg.dock.padding, margin: cfg.dock.margin, shelf, grow, extra: grow + icon * 0.5 + label }
    }
    /// Épaisseur totale de la fenêtre (distance bord d'écran → bord intérieur).
    fn window_thickness(&self) -> f32 {
        self.margin + self.shelf + self.extra
    }
}

/// `""` : moniteur principal (sinon le premier) ; sinon nom RandR exact, ou indice dans la liste.
fn select_monitor<'a>(screen: &'a ScreenInfo, wanted: &str) -> &'a MonitorInfo {
    let wanted = wanted.trim();
    if !wanted.is_empty() {
        let by_name = screen.monitors.iter().find(|m| m.name.eq_ignore_ascii_case(wanted));
        let by_index = wanted.parse::<usize>().ok().and_then(|i| screen.monitors.get(i));
        if let Some(m) = by_name.or(by_index) {
            return m;
        }
        tracing::warn!("moniteur « {wanted} » introuvable (disponibles : {:?}), repli sur le principal", screen.monitors.iter().map(|m| m.name.as_str()).collect::<Vec<_>>());
    }
    screen.primary()
}

/// Rectangle de la fenêtre du Dock en pixels, sur le moniteur donné.
fn window_rect(pos: DockPosition, m: &Metrics, mon: PxRect, ppp: f32) -> PxRect {
    let t = (m.window_thickness() * ppp).ceil() as u32;
    match pos {
        DockPosition::Bottom => PxRect::new(mon.x, mon.y + mon.h as i32 - t as i32, mon.w, t),
        DockPosition::Left => PxRect::new(mon.x, mon.y, t, mon.h),
        DockPosition::Right => PxRect::new(mon.x + mon.w as i32 - t as i32, mon.y, t, mon.h),
    }
}

// ───────────────────────────── IPC ─────────────────────────────

struct IpcHandler {
    model: Arc<Mutex<DockModel>>,
    index: Arc<DesktopIndex>,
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
        })
    }
}

impl transport::Handler for IpcHandler {
    fn handle(&self, cmd: Command) -> Result<Value, RpcError> {
        match &cmd {
            Command::State => return Ok(self.state()),
            Command::Pin { app } if !self.index.is_installed(app) => return Err(RpcError::invalid_params(format!("application introuvable: {app}"))),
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
    backend: Arc<dyn DesktopBackend>,
    index: Arc<DesktopIndex>,
    model: Arc<Mutex<DockModel>>,
    backend_rx: mpsc::Receiver<BackendEvent>,
    cmd_rx: mpsc::Receiver<Command>,
    icons: IconLoader,

    layout: DockLayout,
    layout_dirty: bool,
    metrics: Metrics,

    launcher: Option<Launcher>,
    monitor: PxRect,
    screen: Option<ScreenInfo>,
    /// Rectangle demandé au WM, et géométrie réellement mesurée (position absolue + taille).
    wanted_rect: Option<PxRect>,
    win_geom: Option<PxRect>,
    geom_polls: u32,
    last_geom_poll: Instant,
    reasserts: u8,
    content: egui::Vec2,
    diag: Arc<Mutex<Value>>,

    native: Option<u64>,
    need_place: bool,
    placed_ppp: f32,
    last_region: Option<Vec<PxRect>>,

    intensity: f32,
    last_cursor_main: f32,
    last_tick: Instant,
    hovered: Option<DockItem>,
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

        // Événements du bureau (fenêtres ouvertes, fenêtre active, écrans).
        let (btx, backend_rx) = mpsc::channel();
        let wake: WakeFn = {
            let ctx = ctx.clone();
            Arc::new(move || ctx.request_repaint())
        };
        backend.start_event_stream(btx, wake)?;

        // Commandes IPC (CLI / agents MCP).
        let diag = Arc::new(Mutex::new(Value::Null));
        let (ctx_tx, cmd_rx) = mpsc::channel();
        if let Some(path) = socket_path {
            let handler = Arc::new(IpcHandler { model: Arc::clone(&model), index: Arc::clone(&index), tx: Mutex::new(ctx_tx), ctx: ctx.clone(), diag: Arc::clone(&diag) });
            transport::serve(&path, handler)?;
            tracing::info!("IPC à l'écoute sur {}", path.display());
        }

        let icons = IconLoader::new(&ctx, Arc::clone(&backend));
        Ok(Self {
            metrics: Metrics::new(&config),
            cfg: config,
            cfg_path: config_path,
            backend,
            index,
            model,
            backend_rx,
            cmd_rx,
            icons,
            layout: DockLayout::default(),
            layout_dirty: true,
            launcher: None,
            monitor: PxRect::default(),
            screen: None,
            wanted_rect: None,
            win_geom: None,
            geom_polls: 0,
            last_geom_poll: Instant::now(),
            reasserts: 0,
            content: egui::Vec2::ZERO,
            diag,
            native: None,
            need_place: true,
            placed_ppp: 0.0,
            last_region: None,
            intensity: 0.0,
            last_cursor_main: 0.0,
            last_tick: Instant::now(),
            hovered: None,
            bounce: HashMap::new(),
        })
    }

    fn model(&self) -> std::sync::MutexGuard<'_, DockModel> {
        self.model.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ── fenêtre native ──────────────────────────────────────────────────────

    /// Récupère l'identifiant X11 de la fenêtre créée par winit, une seule fois.
    fn bind_native_window(&mut self, frame: &eframe::Frame) {
        if self.native.is_some() {
            return;
        }
        let id = frame.window_handle().ok().and_then(|h| match h.as_raw() {
            RawWindowHandle::Xcb(h) => Some(u64::from(h.window.get())),
            RawWindowHandle::Xlib(h) => Some(h.window),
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

    /// Place la fenêtre sur le moniteur principal, réserve (ou libère) l'espace avec les struts.
    fn apply_geometry(&mut self, ppp: f32) {
        let Some(win) = self.native else { return };
        let screen = match self.backend.screen_info() {
            Ok(s) => s,
            Err(e) => return tracing::warn!("écrans: {e}"),
        };
        let mon = select_monitor(&screen, &self.cfg.dock.monitor).clone();
        self.monitor = mon.rect;
        let mon = mon.rect;
        let pos = self.cfg.dock.position;
        let rect = window_rect(pos, &self.metrics, mon, ppp);
        if let Err(e) = self.backend.place_window(win, rect) {
            tracing::warn!("placement: {e}");
        }
        // Le WM peut déplacer ou redimensionner la fenêtre : on mesure ensuite (cf. `poll_geometry`).
        self.wanted_rect = Some(rect);
        self.geom_polls = 40;
        self.reasserts = 0;
        // Réservation : socle + marge, mesurés depuis le bord du moniteur. Désactivée en auto-hide.
        let strut = (!self.cfg.dock.autohide).then(|| {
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
            "monitors": self.screen.as_ref().map(|s| s.monitors.iter().map(|m| json!({"name": m.name, "x": m.rect.x, "y": m.rect.y, "w": m.rect.w, "h": m.rect.h, "primary": m.primary})).collect::<Vec<_>>()),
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
                    self.model().apply_snapshot(s.windows, s.active);
                    self.layout_dirty = true;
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
                    self.persist_pins();
                }
            }
            Command::Unpin { app } => {
                if self.model().unpin(&app) {
                    self.persist_pins();
                }
            }
            Command::Badge { app, count } => self.model().set_badge(&app, count),
            Command::Bounce { app } => {
                self.bounce.insert(app, (Instant::now(), false));
            }
            Command::Reload => self.reload_config(),
            Command::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Command::State => {} // traité côté IPC
        }
        self.layout_dirty = true;
    }

    fn persist_pins(&mut self) {
        let pinned = self.model().pinned.clone();
        self.cfg.pinned = pinned;
        if let Err(e) = self.cfg.save(&self.cfg_path) {
            tracing::warn!("enregistrement de la configuration: {e}");
        }
    }

    fn reload_config(&mut self) {
        match Config::load_or_default(&self.cfg_path) {
            Ok(cfg) => {
                self.index.reload();
                self.model().apply_config(&cfg);
                self.metrics = Metrics::new(&cfg);
                self.cfg = cfg;
                self.need_place = true;
                self.layout_dirty = true;
            }
            Err(e) => tracing::warn!("rechargement refusé, configuration conservée: {e}"),
        }
    }

    // ── actions ─────────────────────────────────────────────────────────────

    fn click(&mut self, item: &DockItem) {
        let result: Result<(), String> = match item.kind {
            ItemKind::Launcher => match dockcraft_platform::desktop_entry::split_exec(&self.cfg.dock.launcher_command) {
                // Pas de commande configurée : lanceur intégré (bascule ouvert/fermé).
                cmd if cmd.is_empty() => {
                    self.launcher = if self.launcher.is_some() { None } else { Some(Launcher::new(&self.index)) };
                    Ok(())
                }
                cmd => launch::spawn_detached(&cmd).map_err(|e| e.to_string()),
            },
            ItemKind::App if item.windows.is_empty() => self.launch_app(item, &[]),
            ItemKind::App | ItemKind::Minimized => {
                // Plusieurs fenêtres : rotation ; une seule : activation (désiconifie si besoin).
                let target = self.model().next_window(&item.windows);
                target.map_or(Ok(()), |w| self.backend.activate_window(w).map_err(|e| e.to_string()))
            }
            ItemKind::Stack => item.folder.as_deref().map_or(Ok(()), |p| launch::open_path(p).map_err(|e| e.to_string())),
            ItemKind::Trash => launch::spawn_detached(&["xdg-open".into(), "trash:///".into()]).map_err(|e| e.to_string()),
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

    // ── dessin ──────────────────────────────────────────────────────────────

    fn dark_mode(&self, ctx: &egui::Context) -> bool {
        use dockcraft_core::config::ThemeMode;
        match self.cfg.appearance.theme {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::System => ctx.theme() == egui::Theme::Dark,
        }
    }

    fn paint(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let ppp = ctx.pixels_per_point();
        let m = self.metrics;
        let pos = self.cfg.dock.position;
        let fr = Frame { win: ui.max_rect(), edge: pos };
        let pal = palette(self.dark_mode(&ctx), self.cfg.appearance.shelf_opacity);
        let stroke_w = 1.0 / ppp.max(1.0);

        let layout = std::mem::take(&mut self.layout);
        let slots = layout.slots();

        // 1. Bande non agrandie, centrée sur l'axe principal.
        let strip: Vec<StripItem> = slots
            .iter()
            .map(|s| match s {
                Slot::Item(_) => StripItem { size: m.icon, gap_after: m.gap },
                Slot::Separator => StripItem { size: 1.0, gap_after: m.gap },
            })
            .collect();
        let origin = self.strip_center(ppp, &fr) - magnify::unmagnified_length(&strip) / 2.0;
        // Taille du contenu modifiée (changement d'écran, d'échelle…) : on re-mesure la fenêtre.
        if (ui.max_rect().size() - self.content).length() > 0.5 {
            self.content = ui.max_rect().size();
            self.geom_polls = self.geom_polls.max(15);
        }

        // 2. Intensité animée : montée rapide à l'entrée, descente douce à la sortie.
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32().min(0.1);
        self.last_tick = now;
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        let reach = m.margin + m.shelf + m.grow;
        let inside = pointer.filter(|p| fr.cross_of(*p) <= reach);
        if inside.is_some() && self.intensity == 0.0 {
            // Entrée du curseur : re-mesure la fenêtre (le WM a pu la déplacer depuis le placement).
            self.geom_polls = self.geom_polls.max(3);
        }
        if let Some(p) = inside {
            self.last_cursor_main = fr.main_of(p);
        }
        let target = if inside.is_some() && self.cfg.magnification.enabled { 1.0 } else { 0.0 };
        let tau = if target > self.intensity { MAGNIFY_ENTER_MS } else { MAGNIFY_LEAVE_MS } / 1000.0;
        self.intensity += (target - self.intensity) * (1.0 - (-dt / tau).exp());
        if (target - self.intensity).abs() < 0.004 {
            self.intensity = target;
        }

        // 3. Magnification gaussienne.
        let params = MagnifyParams {
            max_scale: if self.cfg.magnification.enabled { self.cfg.magnification.factor } else { 1.0 },
            sigma: self.cfg.magnification.sigma_icons * (m.icon + m.gap),
            intensity: self.intensity,
        };
        let cursor = (self.intensity > 0.0).then_some(self.last_cursor_main);
        let strip_layout = magnify::layout_strip(&strip, origin, cursor, &params);

        // 4. Socle « verre ».
        let shelf = fr.rect((strip_layout.start - m.pad, strip_layout.end + m.pad), (m.margin, m.margin + m.shelf));
        let painter = ui.painter();
        let radius = CornerRadius::from(self.cfg.appearance.corner_radius);
        painter.rect(shelf, radius, pal.shelf_fill, Stroke::new(stroke_w, pal.shelf_border), StrokeKind::Inside);
        // Liseré lumineux le long du bord extérieur (haut du socle quand le Dock est en bas).
        let inner = shelf.shrink(stroke_w * 2.0);
        painter.rect_stroke(inner, radius, Stroke::new(stroke_w, pal.shelf_highlight), StrokeKind::Inside);

        // 5. Icônes, séparateurs, indicateurs.
        let icon_cross = m.margin + m.pad;
        let tex_px = (m.icon * params.max_scale * ppp).ceil() as u32;
        let mut hovered: Option<DockItem> = None;
        let mut clicked: Option<DockItem> = None;
        let mut label: Option<(String, Rect)> = None;
        let mut first_bounce_done: Vec<String> = Vec::new();

        for (slot, span) in slots.iter().zip(&strip_layout.spans) {
            match slot {
                Slot::Separator => {
                    let c = span.center();
                    painter.line_segment([fr.pos(c, icon_cross), fr.pos(c, icon_cross + m.icon)], Stroke::new(stroke_w, pal.separator));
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
                    let rect = fr.rect((span.start, span.end()), (icon_cross + lift, icon_cross + lift + span.size));

                    match self.icons.texture(&item.icon, tex_px) {
                        Some(tex) => {
                            painter.image(tex, rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                        }
                        None => {
                            painter.rect_filled(rect.shrink(rect.width() * 0.06), CornerRadius::from(rect.width() * 0.22), pal.placeholder);
                            let initial = item.label.chars().next().unwrap_or('?').to_uppercase().to_string();
                            painter.text(rect.center(), Align2::CENTER_CENTER, initial, FontId::proportional(rect.width() * 0.5), pal.label_fg);
                        }
                    }

                    // Point lumineux sous l'icône (plus marqué pour l'application active).
                    if item.running {
                        let (color, r) = if item.active { (pal.dot_active, 2.6) } else { (pal.dot, 2.0) };
                        painter.circle_filled(fr.pos(span.center(), m.margin + m.pad * 0.5), r, color);
                    }
                    // Pastille de notification.
                    if item.badge > 0 {
                        let r = (span.size * 0.2).max(8.0);
                        let c = rect.right_top() + vec2(-r * 0.35, r * 0.35);
                        painter.circle_filled(c, r, pal.badge_bg);
                        painter.text(c, Align2::CENTER_CENTER, item.badge.min(99).to_string(), FontId::proportional(r * 1.15), pal.badge_fg);
                    }

                    // Zone interactive : l'icône étendue à la moitié des espaces voisins et jusqu'au bord de l'écran.
                    let hit = fr.rect((span.start - m.gap / 2.0, span.end() + m.gap / 2.0), (0.0, icon_cross + lift + span.size));
                    let resp = ui.interact(hit, ui.scope_id().with(&item.key), Sense::click());
                    if resp.hovered() {
                        hovered = Some((*item).clone());
                        label = Some((item.label.clone(), rect));
                    }
                    if resp.clicked() {
                        clicked = Some((*item).clone());
                    }
                }
            }
        }

        // 6. Étiquette au-dessus (ou à côté) de l'icône survolée.
        if let (true, Some((text, rect))) = (self.cfg.appearance.show_labels, label) {
            let galley = painter.layout_no_wrap(text, FontId::proportional(13.0), pal.label_fg);
            let size = galley.size() + vec2(16.0, 8.0);
            let anchor = match pos {
                DockPosition::Bottom => pos2(rect.center().x, rect.top() - 6.0 - size.y / 2.0),
                DockPosition::Left => pos2(rect.right() + 8.0 + size.x / 2.0, rect.center().y),
                DockPosition::Right => pos2(rect.left() - 8.0 - size.x / 2.0, rect.center().y),
            };
            let bubble = Rect::from_center_size(anchor, size).translate(vec2((fr.win.left() - (anchor.x - size.x / 2.0)).max(0.0), 0.0));
            painter.rect(bubble, CornerRadius::from(7.0), pal.label_bg, Stroke::new(stroke_w, pal.shelf_border), StrokeKind::Inside);
            painter.galley(bubble.center() - galley.size() / 2.0, galley, pal.label_fg);
        }

        // 7. Région cliquable : le reste de la fenêtre (transparent) laisse passer les clics.
        let reach_out = if self.intensity > 0.01 || inside.is_some() { m.margin + m.shelf + m.grow + m.icon * 0.5 } else { m.margin + m.shelf };
        let region = fr.rect((strip_layout.start - m.pad - 4.0, strip_layout.end + m.pad + 4.0), (0.0, reach_out));
        self.update_input_region(region, ppp);

        // 8. Fichiers déposés sur une icône → ouverts avec cette application.
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());

        // Rendre l'état (le layout a été « emprunté » pendant le dessin).
        self.layout = layout;
        for app in first_bounce_done {
            self.bounce.remove(&app);
        }
        self.bounce.retain(|_, (t0, _)| t0.elapsed().as_secs_f32() < BOUNCE_SECONDS);

        if !dropped.is_empty() {
            if let Some(item) = self.hovered.clone().filter(|i| i.kind == ItemKind::App) {
                if let Err(e) = self.launch_app(&item, &dropped) {
                    tracing::warn!("ouverture de fichiers avec « {} »: {e}", item.label);
                }
            }
        }
        if let Some(item) = clicked {
            self.click(&item);
        }
        self.hovered = hovered;

        // Animations : repeindre tant que quelque chose bouge.
        if self.intensity > 0.0 && self.intensity < 1.0 || !self.bounce.is_empty() || self.hovered.is_some() {
            ctx.request_repaint_after(Duration::from_millis(8));
        }
    }

    fn show_launcher(&mut self, ctx: &egui::Context) {
        let Some(mut launcher) = self.launcher.take() else { return };
        let dark = self.dark_mode(ctx);
        match launcher.show(ctx, &mut self.icons, dark, self.monitor, ctx.pixels_per_point()) {
            Outcome::Keep => self.launcher = Some(launcher),
            Outcome::Close => {}
            Outcome::Launch(entry) => {
                match launch::launch_entry(&entry, None, &[]) {
                    Ok(()) => {
                        self.bounce.insert(entry.id.clone(), (Instant::now(), true));
                    }
                    Err(e) => tracing::warn!("lancement de « {} »: {e}", entry.name),
                }
            }
        }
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
    /// Logique hors dessin : fenêtre native, événements du bureau, commandes IPC, géométrie, layout.
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.bind_native_window(frame);
        self.poll_geometry(ctx);
        self.drain_events(ctx);
        self.icons.poll(ctx);
        let ppp = ctx.pixels_per_point();
        if self.need_place || (ppp - self.placed_ppp).abs() > f32::EPSILON {
            self.apply_geometry(ppp);
        }
        if self.layout_dirty {
            self.layout_dirty = false;
            let layout = self.model().build_layout(&self.cfg, &*self.index);
            self.layout = layout;
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.paint(ui);
        self.show_launcher(ui.ctx());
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
    let r = window_rect(args.config.dock.position, &m, screen.primary().rect, 1.0);

    let viewport = egui::ViewportBuilder::default()
        .with_title("DockCraft")
        .with_app_id("dockcraft")
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        .with_taskbar(false)
        .with_always_on_top()
        .with_window_type(egui::X11WindowType::Dock)
        .with_inner_size([r.w as f32, r.h as f32])
        .with_position([r.x as f32, r.y as f32]);
    let options = eframe::NativeOptions { viewport, renderer: renderer(&args.config), ..Default::default() };

    eframe::run_native("DockCraft", options, Box::new(move |cc| Ok(Box::new(DockApp::new(cc, args)?)))).map_err(|e| UiError::Gui(e.to_string()))
}
