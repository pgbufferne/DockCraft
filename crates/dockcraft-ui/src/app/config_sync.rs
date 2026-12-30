//! Configuration : modèle partagé, enregistrement, rechargement à chaud, épingles et piles de dossiers.

use std::path::PathBuf;

use dockcraft_core::{Config, ConfigEvent, DockModel, config::StackConfig};

use super::{DockApp, metrics::Metrics};

impl DockApp {
    pub(super) fn model(&self) -> std::sync::MutexGuard<'_, DockModel> {
        self.model.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn add_stack_folder(&mut self, ctx: &egui::Context, folder: PathBuf) {
        if !folder.is_dir() {
            return;
        }
        let path_str = folder.to_string_lossy().into_owned();
        let already = self.cfg.stacks.iter().any(|s| dockcraft_core::config::expand_tilde(&s.path) == folder || s.path == path_str);
        if !already {
            self.edit_config(ctx, |c| {
                c.stacks.push(StackConfig { path: path_str, label: None, display: dockcraft_core::config::StackDisplay::Fan });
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
    pub(super) fn set_config(&mut self, ctx: &egui::Context, mut new: Config, save: bool) {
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

    pub(super) fn persist_pins(&mut self, ctx: &egui::Context) {
        let mut cfg = self.cfg.clone();
        cfg.pinned = self.model().pinned.clone();
        self.set_config(ctx, cfg, true);
    }

    pub(super) fn reload_config(&mut self, ctx: &egui::Context) {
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

    pub(super) fn drain_config_events(&mut self, ctx: &egui::Context) {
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
                    self.config_error = Some(dockcraft_core::i18n::strings(&self.cfg.dock.language).save_failed.replace("{msg}", &msg));
                }
            }
            self.refresh_prefs_env(ctx);
        }
    }

    // ── fenêtre native ──────────────────────────────────────────────────────

    /// Modifie la configuration (appliquée tout de suite, sauvegardée avec le debounce habituel).
    pub(super) fn edit_config(&mut self, ctx: &egui::Context, edit: impl FnOnce(&mut Config)) {
        let mut cfg = self.cfg.clone();
        edit(&mut cfg);
        self.set_config(ctx, cfg, true);
    }

    /// Écrit tout de suite les changements en attente (épingles, piles : « sauvegarde immédiate »).
    pub(super) fn flush_config(&self) {
        if let Some(store) = &self.store {
            store.flush();
        }
    }
}
