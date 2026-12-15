//! Pilotage du Dock par un hôte externe, sans eframe : surface `wlr-layer-shell` de `dockcraft-layer-host` (Wayland).
//!
//! `dockcraft-ui` ne dépend pas de l'hôte : le binaire `dockcraft` relie les deux.
//! L'hôte appelle [`HostedDock::frame`] à chaque image, depuis son propre thread (`FnMut + Send + 'static`) ; le contexte
//! egui n'existe qu'à ce moment-là, donc `DockApp` est créé **à la première image**.
//!
//! Limites de la première intégration : une seule surface, donc ni menu contextuel, ni lanceur, ni pile de dossier,
//! ni aperçu des fenêtres (leurs demandes sont abandonnées dans `ui_step`) ; les préférences s'ouvrent dans un
//! processus séparé (`dockcraft --prefs-window`).

use std::sync::{Arc, OnceLock, mpsc};

use dockcraft_core::Config;
use dockcraft_platform::{BackendError, DesktopBackend};
use egui::{Id, LayerId, Pos2, Rect, Ui, UiBuilder, Vec2};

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

/// Le Dock vu par un hôte de rendu externe.
pub struct HostedDock {
    state: State,
    /// Identifiant natif de la surface, publié par le thread principal après `LayerHost::spawn`.
    native: Arc<OnceLock<u64>>,
}

impl HostedDock {
    /// `native` : rempli par l'appelant avec `LayerHost::native_window_id()` ; `quit` : reçoit `()` quand le Dock doit
    /// s'arrêter (`dockcraft --quit`, menu « Quitter », échec au démarrage). Quand l'hôte s'arrête, `quit` est fermé.
    pub fn new(args: RunArgs, native: Arc<OnceLock<u64>>, quit: mpsc::Sender<()>) -> Self {
        Self { state: State::Pending(Box::new((args, quit))), native }
    }

    /// Une image. `size_points` et `pixels_per_point` viennent de `dockcraft_layer_host::FrameInfo`.
    pub fn frame(&mut self, ctx: &egui::Context, size_points: Vec2, pixels_per_point: f32) {
        if let State::Pending(_) = self.state
            && let State::Pending(init) = std::mem::replace(&mut self.state, State::Failed)
        {
            let (args, quit) = *init;
            match DockApp::new(ctx.clone(), args, Some(quit.clone())) {
                Ok(app) => self.state = State::Running(Box::new(app)),
                Err(e) => {
                    tracing::error!("démarrage du Dock: {e}");
                    let _ = quit.send(());
                    return;
                }
            }
        }
        let State::Running(app) = &mut self.state else { return };

        if (ctx.pixels_per_point() - pixels_per_point).abs() > f32::EPSILON {
            ctx.set_pixels_per_point(pixels_per_point);
        }
        if app.native.is_none() {
            match self.native.get() {
                Some(&id) => app.bind_native(id, false), // `place_hosted` a déjà appelé `setup_dock_window`
                None => ctx.request_repaint_after(std::time::Duration::from_millis(50)), // l'id n'est pas encore publié
            }
        }
        app.logic_step(ctx);

        // L'hôte exécute déjà `run_ui` : sa racine est empruntée (`Context::root_ui` y paniquerait). On bâtit donc la nôtre,
        // sur la couche de fond, à la taille de la surface.
        let mut ui = Ui::new(
            ctx.clone(),
            Id::new("dockcraft-hosted-root"),
            UiBuilder::new().layer_id(LayerId::background()).max_rect(Rect::from_min_size(Pos2::ZERO, size_points)),
        );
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
