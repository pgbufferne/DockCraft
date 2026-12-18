//! Pilotage du Dock par un hôte externe, sans eframe : surface `wlr-layer-shell` de `dockcraft-layer-host` (Wayland).
//!
//! `dockcraft-ui` ne dépend pas de l'hôte : le binaire `dockcraft` relie les deux.
//! L'hôte appelle [`HostedDock::frame`] à chaque image, depuis son propre thread (`FnMut + Send + 'static`) ; le contexte
//! egui n'existe qu'à ce moment-là, donc `DockApp` est créé **à la première image**.
//!
//! Surfaces secondaires : si l'hôte les prend en charge (`connect_surfaces`), le Dock leur envoie des
//! [`SurfaceCommand`] (menu, pile, aperçu…) et reçoit des [`HostEvent`] ; leur contenu est dessiné par
//! [`SurfaceRenderer`] dans le contexte egui de chaque surface. Sans cette liaison (ou pour un genre non pris en charge),
//! les demandes sont abandonnées dans `ui_step` et les préférences s'ouvrent dans un processus séparé
//! (`dockcraft --prefs-window`).

use std::{
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, OnceLock, Weak, mpsc},
};

use dockcraft_core::{Config, DockPosition};
use dockcraft_platform::{BackendError, DesktopBackend};
use egui::{Pos2, Rect, Vec2};

use crate::icons::IconLoader;

use super::{
    DockApp, RunArgs, UiError,
    metrics::{Metrics, dock_strut, select_monitor, window_rect},
};

// Le callback de l'hôte est `Send` : l'application qu'il possède doit l'être aussi (erreur de compilation claire sinon).
const _: fn() = || {
    fn assert_send<T: Send>() {}
    assert_send::<DockApp>();
};

enum State {
    /// Pas encore d'image : le contexte egui de l'hôte n'existe pas.
    Pending(Box<(RunArgs, mpsc::Sender<()>)>),
    Running(Box<DockApp>),
    /// Échec au démarrage : l'hôte a été prévenu par `quit`.
    Failed,
}

/// État partagé entre l'image du Dock et le rendu des surfaces secondaires. L'hôte les exécute toutes sur son thread de
/// rendu, l'une après l'autre : le verrou n'est jamais disputé.
type Shared = Arc<Mutex<State>>;

fn lock(state: &Shared) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

/// Ce que `HostedDock::connect_surfaces` prépare, remis au Dock à sa création (première image).
struct Link {
    commands: mpsc::Sender<SurfaceCommand>,
    events: mpsc::Receiver<HostEvent>,
    support: HostSurfaceSupport,
    ctx: Arc<OnceLock<egui::Context>>,
}

/// Le Dock vu par un hôte de rendu externe.
pub struct HostedDock {
    state: Shared,
    /// Identifiant natif de la surface, publié par le thread principal après `LayerHost::spawn`.
    native: Arc<OnceLock<u64>>,
    link: Option<Link>,
}

/// Côté hôte de la liaison avec les surfaces secondaires (cf. [`HostedDock::connect_surfaces`]).
pub struct SurfaceLink {
    /// Demandes du Dock (`SurfaceCommand`), à exécuter par l'hôte.
    pub commands: mpsc::Receiver<SurfaceCommand>,
    /// Retour de l'hôte vers le Dock.
    pub events: HostEvents,
    /// Dessine le contenu des surfaces ouvertes.
    pub renderer: SurfaceRenderer,
}

/// Envoie des [`HostEvent`] au Dock et le réveille. Clonable, utilisable depuis n'importe quel thread.
#[derive(Clone)]
pub struct HostEvents {
    tx: mpsc::Sender<HostEvent>,
    ctx: Arc<OnceLock<egui::Context>>,
}

impl HostEvents {
    pub fn send(&self, event: HostEvent) {
        let _ = self.tx.send(event);
        // Le contexte du Dock n'existe qu'à la première image ; avant, l'événement attend dans le canal.
        if let Some(ctx) = self.ctx.get() {
            ctx.request_repaint();
        }
    }
}

/// Fabrique le callback de rendu d'une surface secondaire. Ne retient le Dock que faiblement : quand l'hôte détruit le
/// Dock (arrêt du rendu), les émetteurs du Dock se ferment comme avant.
#[derive(Clone)]
pub struct SurfaceRenderer {
    state: Weak<Mutex<State>>,
}

impl SurfaceRenderer {
    /// Callback `(contexte egui de la surface, taille en points, échelle)` à donner à l'hôte pour une surface de ce genre.
    /// Chaque surface a son contexte egui, donc ses propres textures : elle a aussi son `IconLoader`, créé à sa première image.
    pub fn ui_fn(&self, kind: SurfaceKind) -> Box<dyn FnMut(&egui::Context, Vec2, f32) + Send + 'static> {
        let state = self.state.clone();
        let mut icons: Option<IconLoader> = None;
        Box::new(move |ctx, size_points, _pixels_per_point| {
            let Some(shared) = state.upgrade() else { return };
            let mut guard = lock(&shared);
            let State::Running(app) = &mut *guard else { return };
            let icons = icons.get_or_insert_with(|| app.new_surface_icons(ctx));
            app.surface_frame(kind, ctx, icons, size_points);
        })
    }
}

impl HostedDock {
    /// `native` : rempli par l'appelant avec `LayerHost::native_window_id()` ; `quit` : reçoit `()` quand le Dock doit
    /// s'arrêter (`dockcraft --quit`, menu « Quitter », échec au démarrage). Quand l'hôte s'arrête, `quit` est fermé.
    pub fn new(args: RunArgs, native: Arc<OnceLock<u64>>, quit: mpsc::Sender<()>) -> Self {
        Self { state: Arc::new(Mutex::new(State::Pending(Box::new((args, quit))))), native, link: None }
    }

    /// Branche les surfaces secondaires : à appeler **avant** la première image. `support` dit lesquelles l'hôte sait
    /// ouvrir ; les demandes des autres sont abandonnées (menu, pile, aperçu, lanceur) ou traitées autrement (préférences).
    pub fn connect_surfaces(&mut self, support: HostSurfaceSupport) -> SurfaceLink {
        let (commands, commands_rx) = mpsc::channel();
        let (events_tx, events) = mpsc::channel();
        let ctx = Arc::new(OnceLock::new());
        self.link = Some(Link { commands, events, support, ctx: Arc::clone(&ctx) });
        SurfaceLink { commands: commands_rx, events: HostEvents { tx: events_tx, ctx }, renderer: SurfaceRenderer { state: Arc::downgrade(&self.state) } }
    }

    /// Une image. `size_points` et `pixels_per_point` viennent de `dockcraft_layer_host::FrameInfo`.
    pub fn frame(&mut self, ctx: &egui::Context, size_points: Vec2, pixels_per_point: f32) {
        let mut guard = lock(&self.state);
        if let State::Pending(_) = *guard
            && let State::Pending(init) = std::mem::replace(&mut *guard, State::Failed)
        {
            let (args, quit) = *init;
            match DockApp::new(ctx.clone(), args, Some(quit.clone())) {
                Ok(mut app) => {
                    if let Some(link) = self.link.take() {
                        let _ = link.ctx.set(ctx.clone());
                        app.attach_surfaces(link.commands, link.events, link.support);
                    }
                    *guard = State::Running(Box::new(app));
                }
                Err(e) => {
                    tracing::error!("démarrage du Dock: {e}");
                    let _ = quit.send(());
                    return;
                }
            }
        }
        let State::Running(app) = &mut *guard else { return };

        if (ctx.pixels_per_point() - pixels_per_point).abs() > f32::EPSILON {
            ctx.set_pixels_per_point(pixels_per_point);
        }
        if app.native.is_none() {
            match self.native.get() {
                Some(&id) => app.bind_native(id, false),                                 // `place_hosted` a déjà appelé `setup_dock_window`
                None => ctx.request_repaint_after(std::time::Duration::from_millis(50)), // l'id n'est pas encore publié
            }
        }
        app.logic_step(ctx);

        // La racine de l'hôte est empruntée : on bâtit la nôtre, à la taille de la surface (cf. `surface::root_ui`).
        let mut ui = crate::surface::root_ui(ctx, size_points);
        app.ui_step(&mut ui);
        app.sync_icon_geometry(ctx, pixels_per_point);
    }
}

/// Placement initial de la surface, **avant** la première image : une layer-surface sans taille ne reçoit pas de
/// `configure` utilisable, donc l'hôte ne dessine rien tant qu'elle n'est pas placée. Ppp supposé = 1, corrigé dès la
/// première image par `apply_geometry`.
pub fn place_hosted(backend: &dyn DesktopBackend, config: &Config, native: u64) -> Result<(), UiError> {
    let screen = backend.screen_info()?;
    let monitor = select_monitor(&screen, config.dock.monitor_index).rect;
    let metrics = Metrics::new(config);
    let pos = config.dock.position;
    backend.setup_dock_window(native, pos)?;
    backend.place_window(native, window_rect(pos, &metrics, monitor, 1.0))?;
    backend.reserve_space(native, dock_strut(config, &metrics, monitor, screen.size, 1.0))?;
    Ok(())
}

/// Nom de la sortie (`wl_output.name`) du moniteur choisi dans la configuration, pour `HostOptions::output`.
pub fn hosted_output(backend: &dyn DesktopBackend, config: &Config) -> Option<String> {
    let screen = backend.screen_info().ok()?;
    let name = select_monitor(&screen, config.dock.monitor_index).name;
    (!name.is_empty()).then_some(name)
}

impl DockApp {
    /// Indique au compositeur où se trouve l'icône de chaque fenêtre (cible de l'animation de minimisation ;
    /// Wayland : `zwlr_foreign_toplevel_handle_v1.set_rectangle`). Rectangles en pixels physiques **absolus**.
    ///
    /// Seules les icônes de la disposition stabilisée comptent (cf. `settled` dans `paint`) ; un rectangle déjà
    /// transmis n'est pas renvoyé. Un indice qui échoue ne doit jamais gêner le Dock : on réessaie plus tard.
    pub(super) fn sync_icon_geometry(&mut self, ctx: &egui::Context, ppp: f32) {
        let hints = std::mem::take(&mut self.icon_hints);
        if hints.is_empty() {
            return;
        }
        let (Some(dock), Some(origin)) = (self.native, self.win_geom) else { return };
        let live: std::collections::HashSet<_> = self.model().windows.iter().map(|w| w.id).collect();
        self.sent_icon_rects.retain(|id, _| live.contains(id));

        let mut retry = false;
        for (id, r) in hints {
            let px = dockcraft_core::PxRect::new(
                origin.x + (r.min.x * ppp).round() as i32,
                origin.y + (r.min.y * ppp).round() as i32,
                (r.width() * ppp).round().max(0.0) as u32,
                (r.height() * ppp).round().max(0.0) as u32,
            );
            if self.sent_icon_rects.get(&id) == Some(&px) {
                continue;
            }
            match self.backend.set_window_icon_geometry(id, dock, px) {
                Ok(()) => {
                    self.sent_icon_rects.insert(id, px);
                }
                // Fenêtre pas encore (ou plus) connue du backend : normal, on retentera à la prochaine image stable.
                Err(BackendError::NoSuchWindow(_)) => retry = true,
                Err(e) => tracing::debug!("indice de géométrie d'icône: {e}"),
            }
        }
        if retry {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }
}

// ── contrat des surfaces secondaires ───────────────────────────────────────────────────────────────────────────────
//
// Types **neutres** (aucune dépendance vers `dockcraft-layer-host`) qui décrivent ce que le Dock demandera à un hôte
// capable d'ouvrir plus d'une surface, et ce que l'hôte lui renverra. Rien ne les émet encore : sous l'hôte actuel,
// `ui_step` abandonne ces fenêtres. Le jour où l'hôte expose ses APIs, le branchement se limite à produire des
// `SurfaceCommand` à la place de `show_*` et à consommer des `HostEvent`.
//
// Conventions communes :
// - longueurs en **points logiques**, repère de la surface du Dock (origine en haut à gauche) — la même unité que
//   `FrameInfo::size_points` ; l'hôte convertit avec l'échelle de la sortie ;
// - une seule surface secondaire de chaque [`SurfaceKind`] à la fois (comme les `Option` de `DockApp`) : rouvrir un
//   genre déjà ouvert la remplace ; `SurfaceCommand::Close` la ferme.

/// Genre de surface secondaire ; sert de clé (une seule ouverte par genre).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SurfaceKind {
    ContextMenu,
    FolderStack,
    WindowPreview,
    Launcher,
    Preferences,
}

/// Popups ancrés au Dock (`xdg_popup` côté Wayland).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupKind {
    ContextMenu,
    FolderStack,
    WindowPreview,
}

impl PopupKind {
    pub fn surface_kind(self) -> SurfaceKind {
        match self {
            Self::ContextMenu => SurfaceKind::ContextMenu,
            Self::FolderStack => SurfaceKind::FolderStack,
            Self::WindowPreview => SurfaceKind::WindowPreview,
        }
    }

    /// Le menu et la pile se ferment au clic extérieur (`xdg_popup.grab`) ; l'aperçu suit le survol et ne prend pas le focus.
    pub fn grabs_by_default(self) -> bool {
        !matches!(self, Self::WindowPreview)
    }
}

/// Un popup ancré sur un rectangle du Dock.
#[derive(Debug, Clone, PartialEq)]
pub struct PopupRequest {
    pub kind: PopupKind,
    /// Rectangle d'ancrage (typiquement l'icône), en points, repère de la surface du Dock (`xdg_positioner.set_anchor_rect`).
    pub anchor: Rect,
    /// Bord de l'écran qui porte le Dock : le popup s'ouvre vers l'intérieur de l'écran, à l'opposé de ce bord.
    pub dock_edge: DockPosition,
    /// Taille demandée, en points (le contenu est dimensionné côté Dock).
    pub size: Vec2,
    /// Fermeture au clic extérieur / à Échap (`xdg_popup.grab`).
    pub grab: bool,
}

impl PopupRequest {
    /// `grab` pris selon [`PopupKind::grabs_by_default`].
    pub fn new(kind: PopupKind, anchor: Rect, dock_edge: DockPosition, size: Vec2) -> Self {
        Self { kind, anchor, dock_edge, size, grab: kind.grabs_by_default() }
    }
}

/// Overlay plein écran (le lanceur d'applications), au-dessus des fenêtres.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OverlayRequest {
    /// Nom de la sortie (`wl_output.name`) ; `None` : celle du Dock.
    pub output: Option<String>,
    /// Le lanceur a une zone de saisie : clavier exclusif tant qu'il est ouvert.
    pub keyboard_exclusive: bool,
}

/// `app_id` de la fenêtre de préférences : toujours en `dockcraft*`, pour que le backend l'exclue de la liste des fenêtres.
pub const PREFS_APP_ID: &str = "dockcraft-prefs";

/// Une fenêtre ordinaire (`xdg_toplevel`) : les préférences.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowRequest {
    /// Doit commencer par `dockcraft`.
    pub app_id: &'static str,
    pub title: String,
    pub size: Vec2,
    pub min_size: Vec2,
    /// Onglet à ouvrir (`appearance`, `position`, `windows`, `advanced`).
    pub tab: Option<String>,
}

impl WindowRequest {
    /// Fenêtre de préférences, mêmes dimensions que le viewport d'eframe.
    pub fn preferences(title: impl Into<String>, tab: Option<String>) -> Self {
        Self { app_id: PREFS_APP_ID, title: title.into(), size: crate::settings_ui::PREFS_SIZE, min_size: Vec2::new(620.0, 460.0), tab }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SurfaceRequest {
    Popup(PopupRequest),
    Launcher(OverlayRequest),
    Preferences(WindowRequest),
}

impl SurfaceRequest {
    pub fn kind(&self) -> SurfaceKind {
        match self {
            Self::Popup(p) => p.kind.surface_kind(),
            Self::Launcher(_) => SurfaceKind::Launcher,
            Self::Preferences(_) => SurfaceKind::Preferences,
        }
    }
}

/// Dock → hôte.
#[derive(Debug, Clone, PartialEq)]
pub enum SurfaceCommand {
    /// Ouvre la surface, ou remplace celle du même genre.
    Open(SurfaceRequest),
    Close(SurfaceKind),
}

/// Fichiers déposés sur le Dock (glisser-déposer externe).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FileDrop {
    pub paths: Vec<PathBuf>,
    /// Position du dépôt, en points, repère de la surface du Dock : le Dock en déduit l'icône visée.
    pub position: Pos2,
}

/// Hôte → Dock.
#[derive(Debug, Clone, PartialEq)]
pub enum HostEvent {
    /// Surface fermée par l'hôte ou par l'utilisateur (clic extérieur, Échap, compositeur) sans demande du Dock.
    SurfaceClosed(SurfaceKind),
    FilesDropped(FileDrop),
}

/// Ce que l'hôte sait faire ; tout à `false` pour un hôte à surface unique. Le Dock s'en sert pour choisir entre la
/// surface native et l'abandon décrit en tête de ce module. `file_drop` : le glisser-déposer arrive dans l'entrée egui de
/// la surface du Dock (`raw.hovered_files` / `raw.dropped_files`), pas par [`HostEvent::FilesDropped`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HostSurfaceSupport {
    pub popups: bool,
    pub overlay: bool,
    pub windows: bool,
    pub file_drop: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_events_wait_in_the_channel_until_the_dock_exists() {
        let (tx, rx) = mpsc::channel();
        let events = HostEvents { tx, ctx: Arc::new(OnceLock::new()) };
        events.send(HostEvent::SurfaceClosed(SurfaceKind::Launcher)); // pas encore de contexte egui : ni panique ni réveil
        assert_eq!(rx.try_recv(), Ok(HostEvent::SurfaceClosed(SurfaceKind::Launcher)));
    }

    #[test]
    fn host_events_wake_the_dock_once_it_exists() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let ctx = egui::Context::default();
        let wakes = Arc::new(AtomicUsize::new(0));
        ctx.set_request_repaint_callback({
            let wakes = Arc::clone(&wakes);
            move |_| {
                wakes.fetch_add(1, Ordering::SeqCst);
            }
        });
        let cell = Arc::new(OnceLock::new());
        assert!(cell.set(ctx).is_ok());
        let (tx, rx) = mpsc::channel();
        HostEvents { tx, ctx: cell }.send(HostEvent::SurfaceClosed(SurfaceKind::Preferences));
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        assert!(rx.try_recv().is_ok());
    }

    #[test]
    fn a_request_reports_the_kind_it_replaces() {
        let anchor = Rect::from_min_size(Pos2::new(10.0, 4.0), Vec2::splat(48.0));
        let popup = SurfaceRequest::Popup(PopupRequest::new(PopupKind::FolderStack, anchor, DockPosition::Bottom, Vec2::new(300.0, 200.0)));
        assert_eq!(popup.kind(), SurfaceKind::FolderStack);
        assert_eq!(SurfaceRequest::Launcher(OverlayRequest::default()).kind(), SurfaceKind::Launcher);
        assert_eq!(SurfaceRequest::Preferences(WindowRequest::preferences("Réglages", None)).kind(), SurfaceKind::Preferences);
    }

    #[test]
    fn only_the_preview_skips_the_grab() {
        assert!(PopupKind::ContextMenu.grabs_by_default());
        assert!(PopupKind::FolderStack.grabs_by_default());
        assert!(!PopupKind::WindowPreview.grabs_by_default());
    }

    #[test]
    fn secondary_windows_keep_a_dockcraft_app_id() {
        assert!(WindowRequest::preferences("x", Some("position".into())).app_id.starts_with("dockcraft"));
    }
}
