//! Clic sur une icône et lancement des applications.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use dockcraft_core::{DockItem, ItemKind};
use dockcraft_platform::launch;

use crate::launcher::Launcher;

use super::DockApp;

impl DockApp {
    // ── actions ─────────────────────────────────────────────────────────────
    pub(super) fn click(&mut self, _ctx: &egui::Context, item: &DockItem) {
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
            ItemKind::App if item.windows.is_empty() => item.app_id.as_deref().map_or(Ok(()), |_id| self.launch_app(item, &[])),
            ItemKind::App | ItemKind::Minimized => {
                use dockcraft_core::config::ActiveClickAction;
                let action = self.cfg.dock.active_click_action;
                let (active_win, visible_wins) = {
                    let model = self.model();
                    let active_in_item = model.active.filter(|a| item.windows.contains(a));
                    let visible: Vec<_> = item.windows.iter().copied().filter(|id| model.windows.iter().any(|w| w.id == *id && !w.minimized)).collect();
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
                        ActiveClickAction::MinimizeActive if visible_wins.len() == 1 => self.backend.minimize_window(visible_wins[0]).map_err(|e| e.to_string()),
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

    pub(super) fn launch_app(&mut self, item: &DockItem, files: &[PathBuf]) -> Result<(), String> {
        let id = item.app_id.as_deref().ok_or("application sans fichier .desktop")?;
        let entry = self.index.get(id).ok_or_else(|| format!("{id} introuvable"))?;
        launch::launch_entry(&entry, None, files).map_err(|e| e.to_string())?;
        self.bounce.insert(id.to_owned(), (Instant::now(), true));
        Ok(())
    }

    // ── masquage intelligent ────────────────────────────────────────────────
}
