//! Modèle de données du Dock : épingles, fenêtres, regroupement par application
//! et répartition en trois zones (lanceur+épinglées | actives | piles+minimisées+corbeille).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::config::{Config, MAX_RECENT_APPS, StackDisplay, expand_tilde};

/// Identifiant de fichier `.desktop`, ex. `org.gnome.Nautilus.desktop`.
pub type AppId = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WindowId(pub u64);

/// Instantané d'une fenêtre de premier niveau, rempli par le backend de plateforme.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: WindowId,
    pub title: String,
    /// `WM_CLASS` : (instance, classe).
    pub wm_instance: Option<String>,
    pub wm_class: Option<String>,
    pub gtk_app_id: Option<String>,
    pub pid: Option<u32>,
    /// Fichier `.desktop` associé, si le backend a pu le déterminer.
    pub app_id: Option<AppId>,
    pub desktop: Option<u32>,
    pub minimized: bool,
    pub demands_attention: bool,
}

/// Informations d'application fournies par la plateforme (index des `.desktop`).
pub trait AppCatalog {
    fn label(&self, app_id: &str) -> Option<String>;
    fn icon_name(&self, app_id: &str) -> Option<String>;
    fn is_installed(&self, app_id: &str) -> bool;
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub enum IconRef {
    /// Nom du thème d'icônes Freedesktop ou chemin absolu.
    Named(String),
    /// Icône embarquée par la fenêtre (`_NET_WM_ICON`).
    Window(WindowId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ItemKind {
    Launcher,
    App,
    Stack,
    Minimized,
    Trash,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DockItem {
    /// Clé stable (animations, identifiants egui).
    pub key: String,
    pub kind: ItemKind,
    pub label: String,
    pub app_id: Option<AppId>,
    pub icon: IconRef,
    pub running: bool,
    pub active: bool,
    pub badge: u32,
    pub windows: Vec<WindowId>,
    pub folder: Option<PathBuf>,
    pub stack_display: Option<StackDisplay>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct DockLayout {
    /// Lanceur + applications épinglées.
    pub zone1: Vec<DockItem>,
    /// Applications actives non épinglées.
    pub zone2: Vec<DockItem>,
    /// Piles, fenêtres minimisées, corbeille (toujours en dernier).
    pub zone3: Vec<DockItem>,
}

/// Élément de bande : icône ou séparateur d'1 px entre deux zones non vides.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Slot<'a> {
    Item(&'a DockItem),
    Separator,
}

impl DockLayout {
    /// `strict` : un séparateur entre chaque zone non vide. Sinon, les zones 1 et 2 se fondent
    /// (seul subsiste le séparateur avant la zone 3 : piles, fenêtres réduites, corbeille).
    pub fn slots(&self, strict: bool) -> Vec<Slot<'_>> {
        let mut out = Vec::new();
        let mut first = true;
        for (i, zone) in [&self.zone1, &self.zone2, &self.zone3].into_iter().enumerate() {
            if zone.is_empty() {
                continue;
            }
            if !first && (strict || i == 2) {
                out.push(Slot::Separator);
            }
            first = false;
            out.extend(zone.iter().map(Slot::Item));
        }
        out
    }
}

#[derive(Debug, Default)]
pub struct DockModel {
    pub pinned: Vec<AppId>,
    pub windows: Vec<WindowInfo>,
    pub active: Option<WindowId>,
    pub badges: HashMap<AppId, u32>,
    /// Applications ayant eu au moins une fenêtre visible durant la session (évite les services système cachés au démarrage).
    known_session_apps: HashSet<AppId>,
    pub background_apps: HashSet<AppId>,
    /// Clés de groupe actives, de la plus récemment focalisée à la plus ancienne.
    recent: Vec<String>,
    /// Applications récemment fermées (ayant un `.desktop`), de la plus récente à la plus ancienne.
    closed_recent: Vec<AppId>,
    pub trash_full: bool,
}

/// Identifiant canonique d'une application. Freedesktop : `firefox` → `firefox.desktop` (un identifiant complet est
/// conservé). Windows : l'identifiant est celui du catalogue (`Firefox.lnk`, chemin d'exécutable, `shell:AppsFolder\…`),
/// gardé tel quel ; un suffixe `.desktop` hérité d'une ancienne configuration est simplement retiré.
pub fn normalize_app_id(app: &str) -> AppId {
    let app = app.trim();
    if cfg!(windows) {
        app.strip_suffix(".desktop").unwrap_or(app).to_owned()
    } else if app.ends_with(".desktop") {
        app.to_owned()
    } else {
        format!("{app}.desktop")
    }
}

fn group_key(w: &WindowInfo) -> String {
    w.app_id.clone().or_else(|| w.wm_class.as_ref().map(|c| format!("class:{c}"))).unwrap_or_else(|| format!("win:{}", w.id.0))
}

impl DockModel {
    pub fn new(cfg: &Config) -> Self {
        Self { pinned: cfg.pinned.iter().map(|a| normalize_app_id(a)).collect(), ..Self::default() }
    }

    pub fn apply_config(&mut self, cfg: &Config) {
        self.pinned = cfg.pinned.iter().map(|a| normalize_app_id(a)).collect();
    }

    pub fn apply_snapshot(&mut self, windows: Vec<WindowInfo>, active: Option<WindowId>) {
        // Conserve la signature historique (utilisée par les tests et IPC) :
        // aucun background_app n'est fourni.
        self.apply_snapshot_with_background(windows, active, Vec::new())
    }

    /// Variante de `apply_snapshot` qui reçoit en plus les applications tournant en
    /// arrière-plan / systray (sans fenêtre visible). Ces applications ne rejoignent
    /// pas `closed_recent` quand leur dernière fenêtre disparaît, et sont retirées
    /// de `closed_recent` si elles y figuraient déjà.
    pub fn apply_snapshot_with_background(&mut self, windows: Vec<WindowInfo>, active: Option<WindowId>, background: Vec<AppId>) {
        let next_apps: HashSet<AppId> = windows.iter().filter_map(|w| w.app_id.clone()).collect();
        self.known_session_apps.extend(next_apps.iter().cloned());
        self.known_session_apps.extend(self.pinned.iter().cloned());

        let next_bg: HashSet<AppId> = background.into_iter().filter(|a| !next_apps.contains(a)).collect();

        let mut prev_apps: HashSet<AppId> = self.windows.iter().filter_map(|w| w.app_id.clone()).collect();
        prev_apps.extend(self.background_apps.iter().cloned());

        // Toute application qui était ouverte ou en systray et qui vient d'être complètement quittée
        // rejoint les 3 dernières applications fermées (hors portails système et DockCraft).
        for app in prev_apps.difference(&next_apps) {
            if next_bg.contains(app) {
                continue;
            }
            let low = app.to_ascii_lowercase();
            // Ignorer DockCraft, les portails Linux et les hôtes UWP Windows sans raccourci lançable.
            let bare = low.strip_suffix(".desktop").unwrap_or(&low);
            let is_unlaunchable_uwp = bare.ends_with(".exe") && !bare.contains(":\\") && !bare.starts_with("shell:");
            if low.starts_with("dockcraft") || low.starts_with("xdg-desktop-portal") || low.contains("portal-") || is_unlaunchable_uwp {
                continue;
            }

            self.closed_recent.retain(|a| a != app);
            self.closed_recent.insert(0, app.clone());
        }

        self.background_apps = next_bg;

        // Toute application ouverte ou en systray sort des fermées.
        self.closed_recent.retain(|a| !next_apps.contains(a) && !self.background_apps.contains(a));
        self.closed_recent.truncate(10);

        // Toute application ouverte ou en systray sort des fermées.
        self.closed_recent.retain(|a| !next_apps.contains(a) && !self.background_apps.contains(a));
        self.closed_recent.truncate(10);

        self.windows = windows;
        if active != self.active {
            self.active = active;
            if let Some(w) = active.and_then(|id| self.windows.iter().find(|w| w.id == id)) {
                let key = group_key(w);
                self.recent.retain(|k| *k != key);
                self.recent.insert(0, key);
            }
        }
        let live: HashSet<String> = self.windows.iter().map(group_key).collect();
        self.recent.retain(|k| live.contains(k));
        // Les groupes jamais activés (apparus en arrière-plan) sont ajoutés en queue.
        for k in self.windows.iter().map(group_key) {
            if !self.recent.contains(&k) {
                self.recent.push(k);
            }
        }
    }

    /// Épingle une application ; renvoie `false` si elle l'était déjà.
    pub fn pin(&mut self, app: &str) -> bool {
        let id = normalize_app_id(app);
        if self.pinned.contains(&id) {
            return false;
        }
        self.pinned.push(id);
        true
    }

    pub fn unpin(&mut self, app: &str) -> bool {
        let id = normalize_app_id(app);
        let before = self.pinned.len();
        self.pinned.retain(|p| *p != id);
        self.pinned.len() != before
    }

    /// Réorganisation par glisser-déposer (indices dans la liste des épinglées).
    pub fn move_pinned(&mut self, from: usize, to: usize) {
        if from < self.pinned.len() && to < self.pinned.len() && from != to {
            let item = self.pinned.remove(from);
            self.pinned.insert(to, item);
        }
    }

    pub fn set_badge(&mut self, app: &str, count: u32) {
        let id = normalize_app_id(app);
        if count == 0 {
            self.badges.remove(&id);
        } else {
            self.badges.insert(id, count);
        }
    }

    /// Fenêtre à activer au prochain clic : la suivante après la fenêtre active (rotation).
    pub fn next_window(&self, windows: &[WindowId]) -> Option<WindowId> {
        match self.active.and_then(|a| windows.iter().position(|w| *w == a)) {
            Some(i) => windows.get((i + 1) % windows.len()).copied(),
            None => windows.first().copied(),
        }
    }

    pub fn build_layout(&self, cfg: &Config, catalog: &dyn AppCatalog, lang: &Option<String>) -> DockLayout {
        self.build_layout_with_capacity(cfg, catalog, None, lang)
    }

    /// Construit la disposition des 3 zones. Si `max_items` est atteint, les fenêtres réduites
    /// d'une même application en Zone 3 sont automatiquement regroupées sous une seule icône avec badge.
    pub fn build_layout_with_capacity(&self, cfg: &Config, catalog: &dyn AppCatalog, max_items: Option<usize>, lang: &Option<String>) -> DockLayout {
        let active_key = self.active.and_then(|id| self.windows.iter().find(|w| w.id == id)).map(group_key);
        let by_group = group_windows(&self.windows);
        let s = crate::i18n::strings(lang);
        let mut layout = DockLayout::default();

        // Zone 1 : lanceur + épinglées.
        layout.zone1.push(launcher_item(s.applications.to_owned()));
        self.push_pinned_apps(&mut layout.zone1, catalog, &by_group, active_key.as_deref());
        // Zone 2 : toutes les applications actives non épinglées, suivies de max 3 récentes fermées.
        let pinned: HashSet<&str> = self.pinned.iter().map(String::as_str).collect();
        self.push_running_apps(&mut layout.zone2, catalog, &by_group, &pinned, active_key.as_deref());
        self.push_background_apps(&mut layout.zone2, catalog, &pinned);
        if cfg.dock.show_recent_apps {
            self.push_closed_recent_apps(&mut layout.zone2, catalog, &pinned);
        }
        // Zone 3 : piles, fenêtres minimisées (regroupées par appli si manque de place), corbeille.
        push_stacks(&mut layout.zone3, cfg);
        self.push_minimized(&mut layout, cfg, catalog, max_items);
        layout.zone3.push(self.trash_item(s.trash.to_owned()));
        layout
    }

    fn push_pinned_apps(&self, zone: &mut Vec<DockItem>, catalog: &dyn AppCatalog, by_group: &WindowGroups<'_>, active_key: Option<&str>) {
        for app in &self.pinned {
            if !catalog.is_installed(app) {
                continue;
            }
            let wins = by_group.iter().find(|(k, _v)| k == app).map(|(_k, v)| window_ids(v)).unwrap_or_default();
            let is_bg = self.background_apps.contains(app);
            zone.push(DockItem {
                key: format!("app:{app}"),
                kind: ItemKind::App,
                label: catalog_label(catalog, app),
                app_id: Some(app.clone()),
                icon: catalog_icon(catalog, app),
                running: !wins.is_empty() || is_bg,
                active: active_key == Some(app.as_str()),
                badge: self.badges.get(app).copied().unwrap_or(0),
                windows: wins,
                folder: None,
                stack_display: None,
            });
        }
    }

    /// Applications non épinglées ayant au moins une fenêtre, dans l'ordre de `recent`.
    fn push_running_apps(&self, zone: &mut Vec<DockItem>, catalog: &dyn AppCatalog, by_group: &WindowGroups<'_>, pinned: &HashSet<&str>, active_key: Option<&str>) {
        for key in &self.recent {
            if pinned.contains(key.as_str()) {
                continue;
            }
            let Some((_k, group)) = by_group.iter().find(|(k, _v)| k == key) else { continue };
            let Some(&first) = group.first() else { continue };
            let app_id = first.app_id.clone();
            zone.push(DockItem {
                key: format!("run:{key}"),
                kind: ItemKind::App,
                label: window_app_label(catalog, first),
                badge: app_id.as_ref().and_then(|a| self.badges.get(a)).copied().unwrap_or(0),
                app_id,
                icon: window_icon(catalog, first),
                running: true,
                active: active_key == Some(key.as_str()),
                windows: window_ids(group),
                folder: None,
                stack_display: None,
            });
        }
    }

    /// Applications en arrière-plan / systray (sans fenêtre visible) : zone 2,
    /// ni épinglées ni déjà présentes via une fenêtre. Cliquer dessus relancera
    /// (ou ramènera) l'application.
    fn push_background_apps(&self, zone: &mut Vec<DockItem>, catalog: &dyn AppCatalog, pinned: &HashSet<&str>) {
        let mut bg_sorted: Vec<&AppId> = self.background_apps.iter().filter(|a| !pinned.contains(a.as_str()) && catalog.is_installed(a)).collect();
        bg_sorted.sort();
        for app in bg_sorted {
            zone.push(self.windowless_app_item(catalog, app, format!("bg:{app}"), true));
        }
    }

    fn push_closed_recent_apps(&self, zone: &mut Vec<DockItem>, catalog: &dyn AppCatalog, pinned: &HashSet<&str>) {
        for app in self.closed_recent.iter().filter(|a| !pinned.contains(a.as_str()) && catalog.is_installed(a)).take(MAX_RECENT_APPS) {
            zone.push(self.windowless_app_item(catalog, app, format!("recent:{app}"), false));
        }
    }

    fn windowless_app_item(&self, catalog: &dyn AppCatalog, app: &AppId, key: String, running: bool) -> DockItem {
        DockItem {
            key,
            kind: ItemKind::App,
            label: catalog_label(catalog, app),
            app_id: Some(app.clone()),
            icon: catalog_icon(catalog, app),
            running,
            active: false,
            badge: self.badges.get(app).copied().unwrap_or(0),
            windows: vec![],
            folder: None,
            stack_display: None,
        }
    }

    /// Fenêtres réduites en zone 3 ; à appeler après les piles, pour que la capacité restante soit juste.
    fn push_minimized(&self, layout: &mut DockLayout, cfg: &Config, catalog: &dyn AppCatalog, max_items: Option<usize>) {
        let min_windows: Vec<&WindowInfo> = self.windows.iter().filter(|w| w.minimized && !cfg.dock.minimize_to_app_icon).collect();
        // +1 : la corbeille, ajoutée ensuite.
        let ungrouped_total = layout.zone1.len() + layout.zone2.len() + layout.zone3.len() + min_windows.len() + 1;
        let should_group_minimized = max_items.is_some_and(|cap| ungrouped_total > cap);
        if should_group_minimized {
            for (k, group) in group_windows(min_windows) {
                let Some(&first) = group.first() else { continue };
                let item = if group.len() == 1 { minimized_item(catalog, first) } else { minimized_group_item(catalog, &k, first, &group) };
                layout.zone3.push(item);
            }
        } else {
            layout.zone3.extend(min_windows.into_iter().map(|w| minimized_item(catalog, w)));
        }
    }

    fn trash_item(&self, label: String) -> DockItem {
        DockItem {
            key: "trash".into(),
            kind: ItemKind::Trash,
            label,
            app_id: None,
            icon: IconRef::Named(if self.trash_full { "user-trash-full" } else { "user-trash" }.into()),
            running: false,
            active: false,
            badge: 0,
            windows: vec![],
            folder: None,
            stack_display: None,
        }
    }
}

/// Fenêtres regroupées par application, dans l'ordre de première apparition.
type WindowGroups<'a> = Vec<(String, Vec<&'a WindowInfo>)>;

fn group_windows<'a>(windows: impl IntoIterator<Item = &'a WindowInfo>) -> WindowGroups<'a> {
    let mut groups: WindowGroups<'a> = Vec::new();
    for w in windows {
        let k = group_key(w);
        match groups.iter_mut().find(|(gk, _v)| *gk == k) {
            Some((_gk, v)) => v.push(w),
            None => groups.push((k, vec![w])),
        }
    }
    groups
}

fn window_ids(windows: &[&WindowInfo]) -> Vec<WindowId> {
    windows.iter().map(|w| w.id).collect()
}

fn catalog_label(catalog: &dyn AppCatalog, app: &str) -> String {
    catalog.label(app).unwrap_or_else(|| app.trim_end_matches(".desktop").to_owned())
}

fn catalog_icon(catalog: &dyn AppCatalog, app: &str) -> IconRef {
    IconRef::Named(catalog.icon_name(app).unwrap_or_else(|| "application-x-executable".into()))
}

/// Nom de l'application d'une fenêtre : catalogue, sinon classe, sinon titre.
fn window_app_label(catalog: &dyn AppCatalog, w: &WindowInfo) -> String {
    w.app_id.as_deref().and_then(|a| catalog.label(a)).or_else(|| w.wm_class.clone()).unwrap_or_else(|| w.title.clone())
}

/// Icône de l'application d'une fenêtre, sinon celle de la fenêtre elle-même.
fn window_icon(catalog: &dyn AppCatalog, w: &WindowInfo) -> IconRef {
    w.app_id.as_deref().and_then(|a| catalog.icon_name(a)).map(IconRef::Named).unwrap_or(IconRef::Window(w.id))
}

fn launcher_item(label: String) -> DockItem {
    DockItem {
        key: "launcher".into(),
        kind: ItemKind::Launcher,
        label,
        app_id: None,
        icon: IconRef::Named("view-app-grid-symbolic".into()),
        running: false,
        active: false,
        badge: 0,
        windows: vec![],
        folder: None,
        stack_display: None,
    }
}

fn push_stacks(zone: &mut Vec<DockItem>, cfg: &Config) {
    for s in &cfg.stacks {
        let path = expand_tilde(&s.path);
        let label = s.label.clone().or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_else(|| s.path.clone());
        zone.push(DockItem {
            key: format!("stack:{}", s.path),
            kind: ItemKind::Stack,
            label,
            app_id: None,
            icon: IconRef::Named("folder".into()),
            running: false,
            active: false,
            badge: 0,
            windows: vec![],
            folder: Some(path),
            stack_display: Some(s.display),
        });
    }
}

fn minimized_item(catalog: &dyn AppCatalog, w: &WindowInfo) -> DockItem {
    DockItem {
        key: format!("min:{}", w.id.0),
        kind: ItemKind::Minimized,
        label: w.title.clone(),
        app_id: w.app_id.clone(),
        icon: window_icon(catalog, w),
        running: false,
        active: false,
        badge: 0,
        windows: vec![w.id],
        folder: None,
        stack_display: None,
    }
}

/// Plusieurs fenêtres réduites d'une même application sous une seule icône avec badge.
fn minimized_group_item(catalog: &dyn AppCatalog, key: &str, first: &WindowInfo, group: &[&WindowInfo]) -> DockItem {
    DockItem {
        key: format!("min-group:{key}"),
        kind: ItemKind::Minimized,
        label: format!("{} ({})", window_app_label(catalog, first), group.len()),
        app_id: first.app_id.clone(),
        icon: window_icon(catalog, first),
        running: false,
        active: false,
        badge: group.len() as u32,
        windows: window_ids(group),
        folder: None,
        stack_display: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Cat;
    impl AppCatalog for Cat {
        fn label(&self, a: &str) -> Option<String> {
            Some(a.trim_end_matches(".desktop").to_uppercase())
        }
        fn icon_name(&self, a: &str) -> Option<String> {
            Some(a.trim_end_matches(".desktop").into())
        }
        fn is_installed(&self, a: &str) -> bool {
            a != normalize_app_id("ghost")
        }
    }
    fn win(id: u64, app: Option<&str>, minimized: bool) -> WindowInfo {
        WindowInfo { id: WindowId(id), app_id: app.map(normalize_app_id), wm_class: app.map(|a| a.trim_end_matches(".desktop").to_string()), minimized, ..Default::default() }
    }
    fn cfg() -> Config {
        Config { pinned: vec!["firefox".into(), "ghost".into()], stacks: Vec::new(), ..Config::default() }
    }
    #[test]
    fn zones_are_split_and_trash_is_last() {
        let c = cfg();
        let mut m = DockModel::new(&c);
        m.apply_snapshot(vec![win(1, Some("firefox.desktop"), false), win(2, Some("gimp.desktop"), false), win(3, Some("vlc.desktop"), true)], Some(WindowId(2)));
        let l = m.build_layout(&c, &Cat, &Some("en".into()));
        let z1: Vec<&str> = l.zone1.iter().map(|i| i.key.as_str()).collect();
        let firefox_key = format!("app:{}", normalize_app_id("firefox"));
        assert_eq!(z1, ["launcher", firefox_key.as_str()], "ghost non installée est ignorée");
        assert!(l.zone1.get(1).unwrap().running);
        assert_eq!(l.zone2.iter().map(|i| i.label.as_str()).collect::<Vec<&str>>(), ["GIMP", "VLC"]);
        assert!(l.zone2.first().unwrap().active);
        assert_eq!(l.zone3.first().unwrap().kind, ItemKind::Minimized);
        assert_eq!(l.zone3.last().unwrap().kind, ItemKind::Trash);
        assert_eq!(l.slots(true).iter().filter(|s| matches!(s, Slot::Separator)).count(), 2);
        // Zones non strictes : zones 1 et 2 fondues, seul le séparateur avant la zone 3 reste.
        assert_eq!(l.slots(false).iter().filter(|s| matches!(s, Slot::Separator)).count(), 1);
    }
    #[test]
    fn running_apps_are_all_shown_and_closed_recents_capped_at_three() {
        let mut c = cfg();
        let mut m = DockModel::new(&c);
        // 5 applications ouvertes : toutes les 5 apparaissent en Zone 2.
        let wins: Vec<WindowInfo> = (1..=5).map(|i| win(i, Some(&format!("app{i}.desktop")), false)).collect();
        m.apply_snapshot(wins.clone(), Some(WindowId(3)));
        m.apply_snapshot(wins, Some(WindowId(1)));
        let l = m.build_layout(&c, &Cat, &Some("en".into()));
        assert_eq!(l.zone2.iter().map(|i| i.label.as_str()).collect::<Vec<&str>>(), ["APP1", "APP3", "APP2", "APP4", "APP5"]);
        // On ferme toutes les fenêtres : seules les 3 dernières fermées restent en Zone 2 (sans point lumineux).
        m.apply_snapshot(vec![], None);
        let l = m.build_layout(&c, &Cat, &Some("en".into()));
        assert_eq!(l.zone2.len(), 3);
        assert!(l.zone2.iter().all(|i| !i.running));
        c.dock.show_recent_apps = false;
        assert!(m.build_layout(&c, &Cat, &Some("en".into())).zone2.is_empty());
    }
    #[test]
    fn minimized_windows_group_when_capacity_exceeded() {
        let c = cfg();
        let mut m = DockModel::new(&c);
        m.apply_snapshot(vec![win(1, Some("firefox.desktop"), true), win(2, Some("firefox.desktop"), true), win(3, Some("firefox.desktop"), true)], None);
        // Sans contrainte : 3 miniatures séparées + Corbeille = 4 en Zone 3
        assert_eq!(m.build_layout_with_capacity(&c, &Cat, Some(20), &Some("en".into())).zone3.len(), 4);
        // Avec capacité dépassée : les 3 Firefox réduites fusionnent en 1 icône avec badge 3
        let l = m.build_layout_with_capacity(&c, &Cat, Some(4), &Some("en".into()));
        assert_eq!(l.zone3.len(), 2);
        assert_eq!(l.zone3.first().unwrap().badge, 3);
        assert_eq!(l.zone3.first().unwrap().windows.len(), 3);
    }
    #[test]
    fn minimize_to_app_icon_hides_minimised_windows_from_zone_3() {
        let mut c = cfg();
        let mut m = DockModel::new(&c);
        m.apply_snapshot(vec![win(3, Some("vlc.desktop"), true)], None);
        assert_eq!(m.build_layout(&c, &Cat, &Some("en".into())).zone3.iter().filter(|i| i.kind == ItemKind::Minimized).count(), 1);
        c.dock.minimize_to_app_icon = true;
        let l = m.build_layout(&c, &Cat, &Some("en".into()));
        assert!(l.zone3.iter().all(|i| i.kind != ItemKind::Minimized));
        assert_eq!(l.zone2.len(), 1, "l'application reste visible en zone 2");
    }
    #[test]
    fn pin_unpin_move_and_badges() {
        let mut m = DockModel::new(&cfg());
        assert!(m.pin("gimp"));
        assert!(!m.pin("gimp.desktop"));
        m.move_pinned(2, 0);
        assert_eq!(m.pinned.first(), Some(&normalize_app_id("gimp")));
        assert!(m.unpin("gimp"));
        m.set_badge("firefox", 3);
        assert_eq!(m.badges[&normalize_app_id("firefox")], 3);
        m.set_badge("firefox", 0);
        assert!(m.badges.is_empty());
    }
    #[test]
    fn window_cycling_wraps_around() {
        let mut m = DockModel::default();
        let ws = [WindowId(1), WindowId(2), WindowId(3)];
        assert_eq!(m.next_window(&ws), Some(WindowId(1)));
        m.active = Some(WindowId(3));
        assert_eq!(m.next_window(&ws), Some(WindowId(1)));
        m.active = Some(WindowId(1));
        assert_eq!(m.next_window(&ws), Some(WindowId(2)));
    }
}
