//! Surfaces secondaires sous un hôte layer-shell : demandes du Dock (`SurfaceCommand`), retours de l'hôte (`HostEvent`)
//! et contenu de chaque surface, dessiné dans son propre contexte egui.
//!
//! Le Dock garde l'état habituel (`menu`, `stack_popup`, `preview_popup`…) : [`DockApp::sync_surfaces`] le compare aux
//! surfaces ouvertes chez l'hôte et émet `Open` / `Close`. L'hôte appelle ensuite [`DockApp::surface_frame`] à chaque image
//! de la surface (via `SurfaceRenderer`).

use std::{
    collections::{HashMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    sync::{Arc, mpsc},
    time::Instant,
};

use dockcraft_core::config::HoverPreviewMode;
use dockcraft_platform::launch;
use egui::{Pos2, Rect, Vec2, vec2};

use crate::{icons::IconLoader, launcher::Outcome, preview_ui::PreviewOutcome, settings_ui::PrefsWindow, stack_ui::StackOutcome};

use super::{DockApp, HostEvent, HostSurfaceSupport, OverlayRequest, PopupKind, PopupRequest, SurfaceCommand, SurfaceKind, SurfaceRequest, WindowRequest};

/// Demande souhaitée pour un genre de surface : `None` = fermée ; la signature identifie le contenu (une autre signature
/// remplace la surface ouverte).
type Wanted = (SurfaceKind, u64, Option<SurfaceRequest>);

fn signature(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// Compare les surfaces souhaitées à celles qui sont ouvertes, met `open` à jour et renvoie les commandes à émettre.
fn plan_surfaces(open: &mut HashMap<SurfaceKind, u64>, wanted: Vec<Wanted>) -> Vec<SurfaceCommand> {
    let mut commands = Vec::new();
    for (kind, sig, request) in wanted {
        match (request, open.get(&kind).copied()) {
            (Some(request), None) => {
                open.insert(kind, sig);
                commands.push(SurfaceCommand::Open(request));
            }
            (Some(request), Some(current)) if current != sig => {
                open.insert(kind, sig);
                commands.push(SurfaceCommand::Open(request));
            }
            (None, Some(_)) => {
                open.remove(&kind);
                commands.push(SurfaceCommand::Close(kind));
            }
            _ => {}
        }
    }
    commands
}

/// Point absolu (points, repère de l'écran virtuel) → repère de la surface du Dock (origine = coin haut-gauche de la
/// barre, `origin_px` en pixels absolus) : l'inverse de ce que fait `open_context_menu`.
fn to_dock_local(abs: Pos2, origin_px: Option<(i32, i32)>, ppp: f32) -> Pos2 {
    let origin = origin_px.map_or(Vec2::ZERO, |(x, y)| vec2(x as f32, y as f32) / ppp);
    abs - origin
}

impl DockApp {
    /// Branche la liaison avec l'hôte (appelé une fois, à la création du Dock).
    pub(super) fn attach_surfaces(&mut self, tx: mpsc::Sender<SurfaceCommand>, rx: mpsc::Receiver<HostEvent>, support: HostSurfaceSupport) {
        self.surface_tx = Some(tx);
        self.host_rx = Some(rx);
        self.surface_support = support;
    }

    /// L'hôte ouvre-t-il des surfaces secondaires ?
    pub(super) fn surfaces_enabled(&self) -> bool {
        self.surface_tx.is_some()
    }

    /// Chargeur d'icônes d'une surface : ses textures vivent dans le contexte egui (donc le moteur de rendu) de cette surface.
    pub(super) fn new_surface_icons(&self, ctx: &egui::Context) -> IconLoader {
        IconLoader::new(ctx, Arc::clone(&self.backend))
    }

    /// Retours de l'hôte : une surface fermée sans demande du Dock (clic extérieur, Échap, compositeur) efface l'état.
    pub(super) fn drain_host_events(&mut self) {
        let Some(rx) = &self.host_rx else { return };
        let events: Vec<HostEvent> = rx.try_iter().collect();
        for event in events {
            match event {
                HostEvent::SurfaceClosed(kind) => {
                    self.open_surfaces.remove(&kind);
                    match kind {
                        SurfaceKind::ContextMenu => self.menu = None,
                        SurfaceKind::FolderStack => self.stack_popup = None,
                        SurfaceKind::WindowPreview => self.preview_popup = None,
                        SurfaceKind::Launcher => {
                            self.launcher = None;
                            self.launcher_closed_at = Some(Instant::now());
                        }
                        SurfaceKind::Preferences => self.prefs = None,
                    }
                }
                // Le glisser-déposer arrive dans l'entrée egui de la surface du Dock (`raw.dropped_files`).
                HostEvent::FilesDropped(_) => {}
            }
        }
    }

    fn dock_anchor(&self, abs: Pos2, ppp: f32) -> Rect {
        let origin = self.win_geom.or(self.wanted_rect).map(|g| (g.x, g.y));
        Rect::from_min_size(to_dock_local(abs, origin, ppp), vec2(1.0, 1.0))
    }

    /// Aligne les surfaces ouvertes chez l'hôte sur l'état du Dock ; les genres non pris en charge sont abandonnés.
    pub(super) fn sync_surfaces(&mut self) {
        let Some(tx) = self.surface_tx.clone() else { return };
        let support = self.surface_support;
        if !support.popups {
            self.menu = None;
            self.stack_popup = None;
            self.preview_popup = None;
        }
        if !support.overlay {
            self.launcher = None;
        }
        if self.prefs.as_ref().is_some_and(PrefsWindow::closed) {
            self.prefs = None;
        }
        // Comme `show_preview` : un menu, une pile ou le réglage « aperçu désactivé » suppriment l'aperçu.
        if self.menu.is_some() || self.stack_popup.is_some() || self.cfg.dock.hover_window_preview == HoverPreviewMode::Off {
            self.preview_popup = None;
        }

        let ppp = self.dock_ctx.pixels_per_point();
        let edge = self.cfg.dock.position;
        let mut wanted: Vec<Wanted> = Vec::with_capacity(5);

        let menu = self.menu.as_ref().map(|m| {
            let anchor = self.dock_anchor(m.anchor(), ppp);
            (signature(&(anchor.min.x.to_bits(), anchor.min.y.to_bits())), SurfaceRequest::Popup(PopupRequest::new(PopupKind::ContextMenu, anchor, edge, m.size())))
        });
        wanted.push((SurfaceKind::ContextMenu, menu.as_ref().map_or(0, |m| m.0), menu.map(|m| m.1)));

        let stack = self.stack_popup.as_ref().map(|s| {
            let anchor = self.dock_anchor(s.anchor(), ppp);
            (signature(&s.folder()), SurfaceRequest::Popup(PopupRequest::new(PopupKind::FolderStack, anchor, edge, s.surface_size())))
        });
        wanted.push((SurfaceKind::FolderStack, stack.as_ref().map_or(0, |s| s.0), stack.map(|s| s.1)));

        let preview = self.preview_popup.as_ref().map(|p| {
            let anchor = self.dock_anchor(p.anchor, ppp);
            (signature(&p.item_key), SurfaceRequest::Popup(PopupRequest::new(PopupKind::WindowPreview, anchor, edge, p.surface_size())))
        });
        wanted.push((SurfaceKind::WindowPreview, preview.as_ref().map_or(0, |p| p.0), preview.map(|p| p.1)));

        let launcher = self.launcher.as_ref().map(|_| SurfaceRequest::Launcher(OverlayRequest { output: None, keyboard_exclusive: true }));
        wanted.push((SurfaceKind::Launcher, 0, launcher));

        // Les préférences ne sont créées dans le Dock que si l'hôte ouvre des fenêtres (sinon : processus séparé).
        let title = dockcraft_core::i18n::strings(self.cfg.dock.language).menu_prefs;
        let prefs = self.prefs.as_ref().filter(|_| support.windows).map(|_| SurfaceRequest::Preferences(WindowRequest::preferences(title, None)));
        wanted.push((SurfaceKind::Preferences, 0, prefs));

        for command in plan_surfaces(&mut self.open_surfaces, wanted) {
            tracing::debug!("Dock → hôte : {command:?}");
            let _ = tx.send(command);
        }
    }

    /// Une image d'une surface secondaire : `ctx` et `icons` sont ceux de la surface, `size` sa taille en points.
    pub(super) fn surface_frame(&mut self, kind: SurfaceKind, ctx: &egui::Context, icons: &mut IconLoader, size: Vec2) {
        icons.poll(ctx);
        let dark = self.dark_mode(ctx);
        match kind {
            SurfaceKind::ContextMenu => self.frame_menu(ctx, icons, dark, size),
            SurfaceKind::FolderStack => self.frame_stack(ctx, icons, dark, size),
            SurfaceKind::WindowPreview => self.frame_preview(ctx, icons, dark, size),
            SurfaceKind::Launcher => self.frame_launcher(ctx, icons, dark, size),
            SurfaceKind::Preferences => self.frame_prefs(ctx, size),
        }
        self.sync_surfaces();
    }

    fn frame_launcher(&mut self, ctx: &egui::Context, icons: &mut IconLoader, dark: bool, size: Vec2) {
        let Some(mut launcher) = self.launcher.take() else { return };
        let lang = self.cfg.dock.language;
        match launcher.show_overlay(ctx, icons, dark, lang, size) {
            Outcome::Keep => self.launcher = Some(launcher),
            Outcome::Close => self.launcher_closed_at = Some(Instant::now()),
            Outcome::Launch(entry) => match launch::launch_entry(&entry, None, &[]) {
                Ok(()) => {
                    self.bounce.insert(entry.id.clone(), (Instant::now(), true));
                    self.dock_ctx.request_repaint(); // le rebond s'anime dans le Dock
                }
                Err(e) => tracing::warn!("lancement de « {} »: {e}", entry.name),
            },
        }
    }

    /// Préférences dans une fenêtre `xdg_toplevel` : les changements sont appliqués au Dock tout de suite (ce que fait
    /// `logic_step` sous eframe), sans attendre sa prochaine image.
    fn frame_prefs(&mut self, ctx: &egui::Context, size: Vec2) {
        let changed = {
            let Some(prefs) = self.prefs.as_mut() else { return };
            let mut ui = crate::surface::root_ui(ctx, size);
            prefs.show_in_root(&mut ui);
            prefs.take_changed()
        };
        if let Some(cfg) = changed {
            let dock_ctx = self.dock_ctx.clone();
            self.set_config(&dock_ctx, cfg, true);
        }
    }

    fn frame_menu(&mut self, ctx: &egui::Context, icons: &mut IconLoader, dark: bool, size: Vec2) {
        let Some(mut session) = self.menu.take() else { return };
        let out = session.show_hosted(ctx, icons, dark, size);
        if let Some(cmd) = out.command {
            // Les commandes agissent sur le Dock (configuration, disposition, rebonds) : elles se redessinent dans son contexte.
            let dock_ctx = self.dock_ctx.clone();
            self.run_menu_command(&dock_ctx, cmd);
            dock_ctx.request_repaint();
        }
        if !out.close {
            self.menu = Some(session);
        }
    }

    fn frame_stack(&mut self, ctx: &egui::Context, icons: &mut IconLoader, dark: bool, size: Vec2) {
        let Some(mut popup) = self.stack_popup.take() else { return };
        match popup.show_hosted(ctx, icons, dark, ctx.pixels_per_point(), size) {
            StackOutcome::Keep => self.stack_popup = Some(popup),
            StackOutcome::Close => {}
            StackOutcome::OpenPath(path) => {
                if let Err(e) = launch::open_path(&path) {
                    tracing::warn!("ouverture depuis la pile « {} »: {e}", path.display());
                }
            }
        }
    }

    fn frame_preview(&mut self, ctx: &egui::Context, icons: &mut IconLoader, dark: bool, size: Vec2) {
        let Some(mut popup) = self.preview_popup.take() else { return };
        let dock_icon_hovered = self.hovered.as_ref().is_some_and(|h| h.key == popup.item_key && !h.windows.is_empty());
        match popup.show_hosted(ctx, icons, dark, ctx.pixels_per_point(), size, dock_icon_hovered) {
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
}

#[cfg(test)]
mod tests {
    use dockcraft_core::DockPosition;
    use egui::pos2;

    use super::*;

    fn popup(kind: PopupKind) -> SurfaceRequest {
        SurfaceRequest::Popup(PopupRequest::new(kind, Rect::from_min_size(pos2(10.0, 4.0), vec2(1.0, 1.0)), DockPosition::Bottom, vec2(200.0, 100.0)))
    }

    fn stack(sig: u64) -> Wanted {
        (SurfaceKind::FolderStack, sig, Some(popup(PopupKind::FolderStack)))
    }

    #[test]
    fn a_wanted_surface_is_opened_once_and_then_left_alone() {
        let mut open = HashMap::new();
        let first = plan_surfaces(&mut open, vec![stack(1)]);
        assert_eq!(first, vec![SurfaceCommand::Open(popup(PopupKind::FolderStack))]);
        // Au repos (rien ne change d'une image à l'autre) : aucune commande, donc aucun réveil de l'hôte.
        assert!(plan_surfaces(&mut open, vec![stack(1)]).is_empty());
    }

    #[test]
    fn another_signature_replaces_the_open_surface() {
        let mut open = HashMap::new();
        plan_surfaces(&mut open, vec![stack(1)]);
        assert_eq!(plan_surfaces(&mut open, vec![stack(2)]).len(), 1, "autre dossier : la pile est rouverte");
        assert!(plan_surfaces(&mut open, vec![stack(2)]).is_empty());
    }

    #[test]
    fn a_surface_that_is_no_longer_wanted_is_closed_once() {
        let mut open = HashMap::new();
        plan_surfaces(&mut open, vec![stack(1)]);
        let none = || vec![(SurfaceKind::FolderStack, 0, None)];
        assert_eq!(plan_surfaces(&mut open, none()), vec![SurfaceCommand::Close(SurfaceKind::FolderStack)]);
        assert!(plan_surfaces(&mut open, none()).is_empty());
    }

    #[test]
    fn kinds_are_independent() {
        let mut open = HashMap::new();
        let wanted = vec![(SurfaceKind::ContextMenu, 7, Some(popup(PopupKind::ContextMenu))), (SurfaceKind::Launcher, 0, None), stack(1)];
        assert_eq!(plan_surfaces(&mut open, wanted).len(), 2, "le lanceur absent ne génère rien");
        let wanted = vec![(SurfaceKind::ContextMenu, 7, None), stack(1)];
        assert_eq!(plan_surfaces(&mut open, wanted), vec![SurfaceCommand::Close(SurfaceKind::ContextMenu)], "la pile reste ouverte");
    }

    #[test]
    fn anchors_are_expressed_in_the_dock_surface() {
        // Dock en bas d'un écran 1080 px à l'échelle 2 : surface en (100, 900) px = (50, 450) pt dans l'écran virtuel.
        assert_eq!(to_dock_local(pos2(60.0, 460.0), Some((100, 900)), 2.0), pos2(10.0, 10.0));
        assert_eq!(to_dock_local(pos2(60.0, 460.0), None, 2.0), pos2(60.0, 460.0), "placement inconnu : repère inchangé");
    }
}
