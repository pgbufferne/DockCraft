//! Fenêtre de préférences autonome (`dockcraft --prefs-window`) : un processus eframe qui n'affiche que les préférences.
//!
//! Sert quand le Dock n'a qu'une surface (hôte layer-shell Wayland) et ne peut pas ouvrir de viewport secondaire.
//! Les changements sont écrits dans config.toml ; le Dock les recharge à chaud (surveillance du fichier).

use std::path::PathBuf;

use dockcraft_core::{Config, ThemeMode};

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
}

impl PrefsApp {
    fn new(cc: &eframe::CreationContext<'_>, args: PrefsArgs) -> Self {
        let dark = match args.config.dock.theme {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::Auto => cc.egui_ctx.theme() == egui::Theme::Dark,
        };
        // Ce processus n'a pas de backend de bureau : pas de liste de moniteurs (l'onglet Position garde l'index saisi).
        let env = PrefsEnv { config_path: args.config_path.clone(), socket_path: args.socket_path, monitors: Vec::new(), dark, backend: "wayland", config_error: None, center: egui::Pos2::ZERO };
        let tab = args.tab.as_deref().and_then(Tab::from_name).unwrap_or(Tab::Appearance);
        Self { prefs: PrefsWindow::new(&args.config, env, tab), config_path: args.config_path }
    }
}

impl eframe::App for PrefsApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(cfg) = self.prefs.take_changed()
            && let Err(e) = cfg.save_atomic(&self.config_path)
        {
            tracing::warn!("enregistrement de {} impossible: {e}", self.config_path.display());
        }
        if self.prefs.closed() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.prefs.show_in_root(ui);
    }
}

/// Ouvre la fenêtre de préférences et bloque jusqu'à sa fermeture.
pub fn run_prefs(args: PrefsArgs) -> Result<(), UiError> {
    let title = dockcraft_core::i18n::strings(args.config.dock.language).menu_prefs;
    let viewport = egui::ViewportBuilder::default().with_title(title).with_app_id("dockcraft-prefs").with_inner_size(PREFS_SIZE).with_min_inner_size([620.0, 460.0]);
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("DockCraft — préférences", options, Box::new(move |cc| Ok(Box::new(PrefsApp::new(cc, args))))).map_err(|e| UiError::Gui(e.to_string()))
}
