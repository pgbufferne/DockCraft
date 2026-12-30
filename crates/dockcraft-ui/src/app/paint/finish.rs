//! Fin d'image : rebonds terminés, fichiers déposés, clic sur une icône, fin du glisser-déposer.

use std::path::PathBuf;

use dockcraft_core::{DockItem, DockPosition, ItemKind};
use egui::Rect;

use crate::stack_ui::StackPopup;

use super::super::DockApp;

impl DockApp {
    /// Les applications dont le premier rebond est terminé : on retire le rebond et on passe leur fenêtre au premier plan.
    pub(super) fn finish_bounces(&mut self, first_bounce_done: Vec<String>) {
        for app in first_bounce_done {
            self.bounce.remove(&app);
            // Passe au premier plan la fenêtre nouvellement ouverte (contourne l'anti-vol de focus X11/Muffin).
            let target = self.model().windows.iter().rev().find(|w| w.app_id.as_deref() == Some(app.as_str())).map(|w| w.id);
            if let Some(w) = target {
                let _ = self.backend.activate_window(w);
            }
        }
    }

    /// Fichiers déposés sur le Dock : les dossiers deviennent des piles, les fichiers s'ouvrent avec l'application survolée.
    pub(super) fn open_dropped(&mut self, ctx: &egui::Context, dropped: Vec<PathBuf>) {
        let (dirs, files): (Vec<PathBuf>, Vec<PathBuf>) = dropped.into_iter().partition(|p| p.is_dir());
        for dir in dirs {
            self.add_stack_folder(ctx, dir);
        }
        if !files.is_empty()
            && let Some(item) = self.hovered.clone().filter(|i| i.kind == ItemKind::App)
            && let Some(_id) = item.app_id.as_deref()
            && let Err(e) = self.launch_app(&item, &files)
        {
            tracing::warn!("ouverture de fichiers avec « {} »: {e}", item.label);
        }
    }

    /// Clic sur une icône : une pile s'ouvre (ou se referme), tout le reste passe par `click`.
    pub(super) fn handle_click(&mut self, ctx: &egui::Context, item: DockItem, rect: Rect, ppp: f32, pos: DockPosition, inner: f32) {
        if item.kind == ItemKind::Stack {
            if self.ignore_next_stack_click {
                self.ignore_next_stack_click = false;
            } else if self.stack_popup.is_some() {
                self.stack_popup = None;
            } else if let Some(folder) = item.folder.clone() {
                let (anchor, monitor) = self.popup_anchor(ppp, pos, rect, inner);
                self.stack_popup = Some(StackPopup::new(folder, item.label.clone(), item.stack_display.unwrap_or_default(), anchor, pos, monitor, self.cfg.dock.language.clone()));
            }
        } else {
            self.click(ctx, &item);
        }
    }

    /// Fin du glisser-déposer : enregistre immédiatement le nouvel ordre des épingles dans config.toml.
    pub(super) fn end_drag_reorder(&mut self, ctx: &egui::Context) {
        if self.drag_pinned.is_some() && !ctx.input(|i| i.pointer.primary_down()) {
            self.drag_pinned = None;
            self.persist_pins(ctx);
            self.flush_config();
        }
    }
}
