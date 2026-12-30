//! Menus contextuels du Dock et exécution de leurs commandes.

use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
    time::Instant,
};

use dockcraft_core::{DockItem, DockPosition, HideMode, ItemKind};
use dockcraft_platform::launch;
use egui::{Rect, Vec2, pos2, vec2};

use crate::{
    launcher::Launcher,
    menu_builders,
    menu_builders::{AppEntryData, AppMenuData, CategoryData, WindowEntry},
    menu_ui::{MenuCommand, MenuItem, MenuSession},
};

use super::DockApp;

/// Ce qui est sous le curseur lors d'un clic droit : détermine le menu affiché.
#[derive(Debug, Clone)]
pub(super) enum MenuTarget {
    /// Séparateur ou marge vide du Dock : menu global direct.
    Global,
    Item(DockItem),
}

impl DockApp {
    /// Ouvre le menu contextuel adapté à `target`, ancré au bord extérieur du Dock sous le curseur
    /// (`local` : points, repère de la fenêtre du Dock).
    pub(super) fn open_context_menu(&mut self, ppp: f32, local: egui::Pos2, target: MenuTarget) {
        let lang = self.cfg.dock.language.clone();
        let items = match &target {
            MenuTarget::Global => menu_builders::dock_global_menu_items(&self.cfg, &lang),
            MenuTarget::Item(item) => self.item_menu_items(item, &lang),
        };
        // Le menu s'ancre au bord extérieur du socle (pas sur le curseur) : il ne recouvre jamais le Dock.
        let m = self.metrics;
        let inner = m.margin + m.shelf;
        let local = match self.cfg.dock.position {
            DockPosition::Top => pos2(local.x, local.y.max(inner)),
            DockPosition::Bottom => pos2(local.x, local.y.min(self.content.y - inner)),
            DockPosition::Left => pos2(local.x.max(inner), local.y),
            DockPosition::Right => pos2(local.x.min(self.content.x - inner), local.y),
        };

        let origin = self.win_geom.or(self.wanted_rect).map_or(Vec2::ZERO, |g| vec2(g.x as f32, g.y as f32) / ppp);
        let mon = self.monitor;
        let monitor = Rect::from_min_size(pos2(mon.x as f32 / ppp, mon.y as f32 / ppp), vec2(mon.w as f32 / ppp, mon.h as f32 / ppp));
        self.menu = Some(MenuSession::new(items, local + origin, self.cfg.dock.position, monitor));
    }

    /// Routage : le type de l'élément survolé décide du menu (cf. `menu_builders`).
    fn item_menu_items(&self, item: &DockItem, lang: &Option<String>) -> Vec<MenuItem> {
        match item.kind {
            ItemKind::Launcher => menu_builders::launcher_menu_items(self.category_data(), &self.cfg, lang),
            ItemKind::Stack => menu_builders::stack_menu_items(item.key.clone(), item.folder.clone(), item.stack_display.unwrap_or_default(), &self.cfg, lang),
            ItemKind::App => {
                let model = self.model();
                let windows = item
                    .windows
                    .iter()
                    .filter_map(|id| model.windows.iter().find(|w| w.id == *id))
                    .map(|w| WindowEntry { id: w.id, title: w.title.clone(), minimized: w.minimized, active: model.active == Some(w.id) })
                    .collect();
                let actions = item.app_id.as_deref().and_then(|a| self.index.get(a)).map(|e| e.actions.iter().map(|a| (a.id.clone(), a.name.clone())).collect()).unwrap_or_default();
                let pinned = item.app_id.as_ref().is_some_and(|a| model.pinned.contains(a));
                menu_builders::app_menu_items(&AppMenuData { app_id: item.app_id.clone(), windows, actions, pinned }, &self.cfg, lang)
            }
            ItemKind::Minimized => {
                if item.windows.len() > 1 {
                    let model = self.model();
                    let windows = item
                        .windows
                        .iter()
                        .filter_map(|id| model.windows.iter().find(|w| w.id == *id))
                        .map(|w| WindowEntry { id: w.id, title: w.title.clone(), minimized: w.minimized, active: model.active == Some(w.id) })
                        .collect();
                    menu_builders::app_menu_items(&AppMenuData { app_id: None, windows, actions: vec![], pinned: false }, &self.cfg, lang)
                } else {
                    match item.windows.first() {
                        Some(w) => menu_builders::minimized_menu_items(*w, &self.cfg, lang),
                        None => menu_builders::dock_global_menu_items(&self.cfg, lang),
                    }
                }
            }
            ItemKind::Trash => menu_builders::trash_menu_items(dockcraft_platform::trash::is_empty(), &self.cfg, lang),
        }
    }

    fn category_data(&self) -> Vec<CategoryData> {
        self.index
            .apps_by_category()
            .into_iter()
            .map(|(cat, apps)| CategoryData {
                label: cat.label(&self.cfg.dock.language),
                apps: apps.iter().map(|e| AppEntryData { id: e.id.clone(), name: e.name.clone(), icon: e.icon.clone() }).collect(),
            })
            .collect()
    }

    pub(super) fn show_menu(&mut self, ctx: &egui::Context) {
        let Some(mut session) = self.menu.take() else { return };
        let dark = self.dark_mode(ctx);
        let pointer_down = ctx.input(|i| i.pointer.any_down()) || self.backend.any_pointer_button_down();
        let out = session.show(ctx, &mut self.icons, dark, pointer_down);
        if let Some(cmd) = out.command {
            self.run_menu_command(ctx, cmd);
        }
        if !out.close {
            self.menu = Some(session);
        }
    }

    fn run_menu_command(&mut self, ctx: &egui::Context, cmd: MenuCommand) {
        let warn = |what: &str, r: Result<(), String>| {
            if let Err(e) = r {
                tracing::warn!("{what}: {e}");
            }
        };
        match cmd {
            // ── menu global ──
            MenuCommand::ToggleMagnification => self.edit_config(ctx, |c| c.dock.magnification_enabled = !c.dock.magnification_enabled),
            MenuCommand::ToggleAutoHide => self.edit_config(ctx, |c| c.dock.hide_mode = if c.dock.hide_mode == HideMode::AlwaysVisible { HideMode::AutoHide } else { HideMode::AlwaysVisible }),
            MenuCommand::SetPosition(p) => self.edit_config(ctx, |c| c.dock.position = p),
            MenuCommand::ToggleMinimizeToApp => self.edit_config(ctx, |c| c.dock.minimize_to_app_icon = !c.dock.minimize_to_app_icon),
            MenuCommand::OpenPrefs => self.open_prefs(ctx, None),
            MenuCommand::ReloadConfig => self.reload_config(ctx),
            MenuCommand::Quit => self.request_quit(ctx),
            // ── bouton « Applications » ──
            MenuCommand::OpenLauncher => self.launcher = Some(Launcher::new(&self.index)),
            MenuCommand::RefreshApps => {
                // Re-scan immédiat des répertoires .desktop (XDG, Flatpak, Snap), sans redémarrer.
                self.index.reload();
                self.layout_dirty = true;
                if self.launcher.is_some() {
                    self.launcher = Some(Launcher::new(&self.index));
                }
                tracing::info!("liste des applications rafraîchie ({} entrées)", self.index.entries().len());
            }
            MenuCommand::LaunchApp(id) => match self.index.get(&id) {
                Some(entry) => match launch::launch_entry(&entry, None, &[]) {
                    Ok(()) => {
                        self.bounce.insert(entry.id.clone(), (Instant::now(), true));
                    }
                    Err(e) => tracing::warn!("lancement de « {} »: {e}", entry.name),
                },
                None => tracing::warn!("{id} introuvable"),
            },
            // ── icône d'application ──
            MenuCommand::ActivateWindow(w) => warn("activation de la fenêtre", self.backend.activate_window(w).map_err(|e| e.to_string())),
            MenuCommand::LaunchAction { app_id, action } => match self.index.get(&app_id) {
                Some(entry) => match launch::launch_entry(&entry, Some(&action), &[]) {
                    Ok(()) => {
                        self.bounce.insert(app_id, (Instant::now(), true));
                    }
                    Err(e) => tracing::warn!("action « {action} » de {}: {e}", entry.name),
                },
                None => tracing::warn!("{app_id} introuvable"),
            },
            MenuCommand::SetPinned { app_id, pinned } => {
                if !app_id.is_empty() {
                    {
                        let mut model = self.model();
                        if pinned {
                            model.pin(&app_id);
                        } else {
                            model.unpin(&app_id);
                        }
                    }
                    self.persist_pins(ctx);
                    self.flush_config();
                }
            }

            MenuCommand::AddStack => {
                let tx = self.folder_pick_tx.clone();
                let ctx = ctx.clone();
                let title = dockcraft_core::i18n::strings(&self.cfg.dock.language).pick_folder_title;
                std::thread::spawn(move || {
                    if let Some(folder) = pick_folder_dialog(title) {
                        let _ = tx.send(folder);
                        ctx.request_repaint();
                    }
                });
            }

            MenuCommand::MinimizeWindows(ids) => ids.into_iter().for_each(|w| warn("réduction de la fenêtre", self.backend.minimize_window(w).map_err(|e| e.to_string()))),
            // `_NET_CLOSE_WINDOW` : fermeture « polie » par le WM (l'appli peut demander confirmation).
            MenuCommand::CloseWindows(ids) => ids.into_iter().for_each(|w| warn("fermeture de la fenêtre", self.backend.close_window(w).map_err(|e| e.to_string()))),
            // ── zone 3 ──
            MenuCommand::SetStackDisplay { key, display } => {
                self.edit_config(ctx, |c| {
                    if let Some(s) = c.stacks.iter_mut().find(|s| format!("stack:{}", s.path) == key) {
                        s.display = display;
                    }
                });
                self.flush_config();
                self.stack_popup = None;
            }

            MenuCommand::CloseWindow(w) => warn("fermeture de la fenêtre", self.backend.close_window(w).map_err(|e| e.to_string())),
            MenuCommand::OpenFolder(path) => warn("ouverture du dossier", launch::open_path(&path).map_err(|e| e.to_string())),
            MenuCommand::RemoveStack(key) => {
                self.edit_config(ctx, |c| c.stacks.retain(|s| format!("stack:{}", s.path) != key));
                self.flush_config();
            }
            MenuCommand::OpenTrash => warn("ouverture de la corbeille", launch::open_trash().map_err(|e| e.to_string())),
            MenuCommand::EmptyTrash => {
                // Peut être long (gros fichiers) : hors du thread UI ; l'icône est réévaluée ensuite.
                let (ctx, flag) = (ctx.clone(), Arc::clone(&self.trash_refresh));
                std::thread::spawn(move || {
                    if let Err(e) = dockcraft_platform::trash::empty() {
                        tracing::warn!("vidage de la corbeille: {e}");
                    }
                    flag.store(true, Ordering::Release);
                    ctx.request_repaint();
                });
            }
        }
        self.layout_dirty = true;
    }
}

fn pick_folder_dialog(title: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // Le titre vient d'un fichier de langue : on double les apostrophes (droites et typographiques, que PowerShell
        // traite aussi comme des délimiteurs) pour qu'il reste du texte et ne devienne jamais du code.
        let title: String = title.chars().flat_map(|c| std::iter::repeat_n(c, if matches!(c, '\'' | '‘' | '’' | '‚' | '‛') { 2 } else { 1 })).collect();
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; $f = New-Object System.Windows.Forms.FolderBrowserDialog; $f.Description = '{title}'; if ($f.ShowDialog() -eq 'OK') {{ [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; Write-Output $f.SelectedPath }}"
        );
        let out = std::process::Command::new("powershell").args(["-NoProfile", "-STA", "-Command", &script]).creation_flags(CREATE_NO_WINDOW).output().ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!s.is_empty()).then(|| PathBuf::from(s))
    }
    #[cfg(not(windows))]
    {
        let zenity_title = format!("--title={title}");
        for (bin, args) in [("zenity", vec!["--file-selection", "--directory", &zenity_title]), ("kdialog", vec!["--getexistingdirectory", ".", "--title", title])] {
            if let Ok(out) = std::process::Command::new(bin).args(&args).output()
                && out.status.success()
            {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                if !s.is_empty() {
                    return Some(PathBuf::from(s));
                }
            }
        }
        None
    }
}
