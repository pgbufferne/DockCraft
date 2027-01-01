//! Fenêtre de préférences autonome (`dockcraft --prefs-window`) : un processus eframe qui n'affiche que les préférences.
//!
//! Sert quand le Dock n'a qu'une surface (hôte layer-shell Wayland) et ne peut pas ouvrir de viewport secondaire.
//! Les changements sont écrits dans config.toml ; le Dock les recharge à chaud (surveillance du fichier).

use std::path::PathBuf;

use std::sync::Arc;

use dockcraft_core::{Config, ThemeMode};
use dockcraft_platform::{AppIndex, BackendChoice, Capabilities, ScreenInfo, create_backend_with};

use crate::{
    UiError,
    settings_ui::{PREFS_SIZE, PrefsEnv, PrefsWindow, Tab},
};

pub struct PrefsArgs {
    pub config_path: PathBuf,
    pub config: Config,
    /// Onglet à ouvrir (`appearance`, `position`, `windows`, `advanced`) ; inconnu ou `None` : le premier.
    pub tab: Option<String>,
    /// Socket du Dock, pour l'indicateur « à l'écoute » de l'onglet Avancé.
    pub socket_path: Option<PathBuf>,
}

struct PrefsApp {
    prefs: PrefsWindow,
    config_path: PathBuf,
    /// Conservés pour retraduire les libellés des écrans quand la langue change.
    env: PrefsEnv,
    screen: Option<ScreenInfo>,
}

impl PrefsApp {
    fn new(cc: &eframe::CreationContext<'_>, args: PrefsArgs, desktop: Option<(ScreenInfo, &'static str, Capabilities)>) -> Self {
        let dark = match args.config.dock.theme {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::Auto => cc.egui_ctx.theme() == egui::Theme::Dark,
        };
        // Écrans et nom du backend si le bureau a pu être interrogé ; sinon liste vide (l'onglet Position garde l'index saisi).
        let (screen, backend, positioning) = match desktop {
            Some((screen, backend, caps)) => (Some(screen), backend, caps.positioning),
            None => (None, "?", true),
        };
        let monitors = screen.as_ref().map(|s| crate::app::monitor_labels(s, &args.config.dock.language)).unwrap_or_default();
        let env = PrefsEnv { config_path: args.config_path.clone(), socket_path: args.socket_path, monitors, dark, backend, config_error: None, center: egui::Pos2::ZERO, positioning };
        let tab = args.tab.as_deref().and_then(Tab::from_name).unwrap_or(Tab::Appearance);
        Self { prefs: PrefsWindow::new(&args.config, env.clone(), tab), config_path: args.config_path, env, screen }
    }
}

impl eframe::App for PrefsApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(cfg) = self.prefs.take_changed() {
            if let Some(screen) = &self.screen {
                self.env.monitors = crate::app::monitor_labels(screen, &cfg.dock.language);
                self.prefs.update_env(self.env.clone());
            }
            if let Err(e) = cfg.save_atomic(&self.config_path) {
                tracing::warn!("enregistrement de {} impossible: {e}", self.config_path.display());
            }
        }
        if self.prefs.closed() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.prefs.show_in_root(ui);
    }
}

/// Interroge le bureau (sélection de backend habituelle, `Auto` ou `DOCKCRAFT_BACKEND`) pour lister les écrans : ce
/// processus n'est pas le Dock et n'a pas de backend à lui. Index d'applications vide : seul `screen_info` sert ici.
/// Toute indisponibilité (pas de session, protocoles absents…) donne `None`, sans bruit.
fn probe_desktop() -> Option<(ScreenInfo, &'static str, Capabilities)> {
    let index = Arc::new(AppIndex::from_dirs(Vec::new()));
    let backend = create_backend_with(index, BackendChoice::Auto).ok()?;
    let screen = backend.screen_info().ok()?;
    Some((screen, backend.name(), backend.capabilities()))
}

/// Ouvre la fenêtre de préférences et bloque jusqu'à sa fermeture.
pub fn run_prefs(args: PrefsArgs) -> Result<(), UiError> {
    let title = dockcraft_core::i18n::strings(&args.config.dock.language).menu_prefs;
    let viewport = egui::ViewportBuilder::default().with_title(title).with_app_id(crate::app::PREFS_APP_ID).with_inner_size(PREFS_SIZE).with_min_inner_size([620.0, 460.0]);
    let desktop = probe_desktop();
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(title, options, Box::new(move |cc| Ok(Box::new(PrefsApp::new(cc, args, desktop))))).map_err(|e| UiError::Gui(e.to_string()))
}
