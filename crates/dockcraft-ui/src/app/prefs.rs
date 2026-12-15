//! Fenêtre de préférences.

use egui::pos2;

use crate::settings_ui::{PrefsEnv, PrefsWindow, Tab};

use super::{DockApp, metrics::ordered_monitors};

impl DockApp {
    fn prefs_env(&self, ctx: &egui::Context) -> PrefsEnv {
        let ppp = ctx.pixels_per_point();
        let monitors = self
            .screen
            .as_ref()
            .map(|s| {
                ordered_monitors(s)
                    .iter()
                    .enumerate()
                    .map(|(i, m)| format!("{i} — {} ({}×{}){}", if m.name.is_empty() { "écran" } else { &m.name }, m.rect.w, m.rect.h, if m.primary { " · principal" } else { "" }))
                    .collect()
            })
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

    pub(super) fn refresh_prefs_env(&self, ctx: &egui::Context) {
        if let Some(p) = &self.prefs {
            p.update_env(self.prefs_env(ctx));
        }
    }

    pub(super) fn open_prefs(&mut self, ctx: &egui::Context, tab: Option<Tab>) {
        if self.is_hosted() {
            self.spawn_prefs_process(tab);
            return;
        }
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

    /// Sous un hôte layer-shell, une seule surface existe : les préférences tournent dans un processus séparé
    /// (`dockcraft --prefs-window`, fenêtre eframe — XWayland). Elles écrivent config.toml, que le Dock recharge à chaud.
    fn spawn_prefs_process(&mut self, tab: Option<Tab>) {
        if self.last_prefs_spawn.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(3)) {
            return; // double clic / commande répétée : la fenêtre est déjà en train de s'ouvrir
        }
        self.last_prefs_spawn = Some(std::time::Instant::now());
        let exe = match std::env::current_exe() {
            Ok(p) => p,
            Err(e) => return tracing::warn!("préférences : exécutable introuvable: {e}"),
        };
        let mut argv = vec![exe.to_string_lossy().into_owned(), "--config".into(), self.cfg_path.to_string_lossy().into_owned(), "--prefs-window".into()];
        argv.extend(tab.map(|t| t.name().to_owned()));
        if let Err(e) = dockcraft_platform::launch::spawn_detached(&argv) {
            tracing::warn!("préférences : lancement du processus impossible: {e}");
        }
    }

    pub(super) fn show_prefs(&mut self, ctx: &egui::Context) {
        if self.prefs.as_ref().is_some_and(PrefsWindow::closed) {
            self.prefs = None;
        }
        if let Some(p) = &self.prefs {
            p.show(ctx); // sans cet appel, la fenêtre se ferme : aucune ressource tant qu'elle est fermée
        }
    }
}
