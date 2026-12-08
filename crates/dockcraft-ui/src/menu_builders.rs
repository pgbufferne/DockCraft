//! Contenu des menus contextuels. Fonctions pures (données en entrée, [`MenuItem`] en sortie) : le routage
//! « quel menu pour quel élément » se teste sans interface graphique.

use std::path::PathBuf;

use dockcraft_core::{Config, DockPosition, HideMode, IconRef, Language, WindowId, config::StackDisplay};

use crate::menu_ui::{Mark, MenuCommand, MenuItem};

/// Longueur maximale d'un titre de fenêtre dans un menu.
pub const MAX_TITLE_CHARS: usize = 40;

pub fn truncate_title(title: &str, max: usize) -> String {
    let title = title.trim();
    if title.is_empty() {
        return "(sans titre)".into();
    }
    if title.chars().count() <= max { title.to_owned() } else { title.chars().take(max - 1).collect::<String>().trim_end().to_owned() + "…" }
}

/// Assemble des groupes en ne gardant que les non vides, séparés par un trait : jamais de séparateur
/// en tête, en queue ou en double.
fn join_groups(groups: Vec<Vec<MenuItem>>) -> Vec<MenuItem> {
    let mut out = Vec::new();
    for g in groups.into_iter().filter(|g| !g.is_empty()) {
        if !out.is_empty() {
            out.push(MenuItem::Separator);
        }
        out.extend(g);
    }
    out
}

// ───────────────────────────── menu global du Dock ─────────────────────────────

/// Le menu global : ouvert directement par un clic droit sur un séparateur ou une marge, et réutilisé tel quel
/// sous « DockCraft ▸ » dans tous les autres menus.
pub fn dock_global_menu_items(cfg: &Config, lang: Language) -> Vec<MenuItem> {
    let d = &cfg.dock;
    let s = dockcraft_core::i18n::strings(lang);
    vec![
        MenuItem::cmd(s.menu_magnification, MenuCommand::ToggleMagnification).checked(d.magnification_enabled),
        MenuItem::cmd(s.menu_autohide, MenuCommand::ToggleAutoHide).checked(d.hide_mode != HideMode::AlwaysVisible),
        MenuItem::submenu(s.menu_position, DockPosition::ALL.iter().map(|&p| MenuItem::cmd(p.label(lang), MenuCommand::SetPosition(p)).radio(d.position == p)).collect()),
        MenuItem::cmd(s.menu_minimize_to_app, MenuCommand::ToggleMinimizeToApp).checked(d.minimize_to_app_icon),
        MenuItem::Separator,
        MenuItem::cmd(s.menu_add_stack, MenuCommand::AddStack),
        MenuItem::Separator,
        MenuItem::cmd(s.menu_prefs, MenuCommand::OpenPrefs),
        MenuItem::cmd(s.menu_reload, MenuCommand::ReloadConfig),
        MenuItem::cmd(s.menu_quit, MenuCommand::Quit),
    ]
}

/// Ajoute, tout en bas, un double trait puis le sous-menu « DockCraft ▸ ».
fn with_dock_submenu(mut items: Vec<MenuItem>, cfg: &Config, lang: Language) -> Vec<MenuItem> {
    if !items.is_empty() {
        items.push(MenuItem::DoubleSeparator);
    }
    items.push(MenuItem::submenu("DockCraft", dock_global_menu_items(cfg, lang)));
    items
}

// ───────────────────────────── bouton « Applications » ─────────────────────────────

pub struct AppEntryData {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
}

pub struct CategoryData {
    pub label: &'static str,
    pub apps: Vec<AppEntryData>,
}

pub fn launcher_menu_items(categories: Vec<CategoryData>, cfg: &Config, lang: Language) -> Vec<MenuItem> {
    let any = !categories.is_empty();
    let s = dockcraft_core::i18n::strings(lang);
    let mut by_category = MenuItem::submenu(
        s.menu_categories,
        categories
            .into_iter()
            .map(|cat| {
                MenuItem::submenu(
                    cat.label,
                    cat.apps
                        .into_iter()
                        .map(|a| {
                            let icon = IconRef::Named(a.icon.unwrap_or_else(|| "application-x-executable".into()));
                            MenuItem::cmd(a.name, MenuCommand::LaunchApp(a.id)).with_icon(icon)
                        })
                        .collect(),
                )
            })
            .collect(),
    );
    if !any {
        by_category = by_category.disabled();
    }
    with_dock_submenu(
        join_groups(vec![vec![MenuItem::cmd(s.menu_open_launcher, MenuCommand::OpenLauncher)], vec![by_category, MenuItem::cmd(s.menu_refresh_apps, MenuCommand::RefreshApps)]]),
        cfg,
        lang,
    )
}

// ───────────────────────────── icône d'application (zones 1 et 2) ─────────────────────────────

pub struct WindowEntry {
    pub id: WindowId,
    pub title: String,
    pub minimized: bool,
    /// Fenêtre qui possède le focus (`_NET_ACTIVE_WINDOW`).
    pub active: bool,
}

pub struct AppMenuData {
    /// `None` : fenêtre sans fichier `.desktop` (pas d'épingle ni d'actions possibles).
    pub app_id: Option<String>,
    pub windows: Vec<WindowEntry>,
    /// Actions `[Desktop Action …]` : (identifiant, libellé localisé).
    pub actions: Vec<(String, String)>,
    pub pinned: bool,
}

pub fn app_menu_items(d: &AppMenuData, cfg: &Config, lang: Language) -> Vec<MenuItem> {
    let s = dockcraft_core::i18n::strings(lang);
    let windows: Vec<MenuItem> = d
        .windows
        .iter()
        .map(|w| {
            let mark = if w.active {
                Mark::Check(true)
            } else if w.minimized {
                Mark::Minimized
            } else {
                Mark::None
            };
            MenuItem::cmd(truncate_title(&w.title, MAX_TITLE_CHARS), MenuCommand::ActivateWindow(w.id)).marked(mark)
        })
        .collect();

    let actions: Vec<MenuItem> = match &d.app_id {
        Some(app_id) => d.actions.iter().map(|(action, label)| MenuItem::cmd(label.clone(), MenuCommand::LaunchAction { app_id: app_id.clone(), action: action.clone() })).collect(),
        None => Vec::new(),
    };

    let mut manage = vec![{
        let pin = MenuItem::cmd(s.menu_keep_in_dock, MenuCommand::SetPinned { app_id: d.app_id.clone().unwrap_or_default(), pinned: !d.pinned }).checked(d.pinned);
        if d.app_id.is_some() { pin } else { pin.disabled() }
    }];
    let visible: Vec<WindowId> = d.windows.iter().filter(|w| !w.minimized).map(|w| w.id).collect();
    if !visible.is_empty() {
        manage.push(MenuItem::cmd(s.menu_minimize_all, MenuCommand::MinimizeWindows(visible)));
    }
    if !d.windows.is_empty() {
        manage.push(MenuItem::cmd(s.menu_quit_app, MenuCommand::CloseWindows(d.windows.iter().map(|w| w.id).collect())));
    }

    with_dock_submenu(join_groups(vec![windows, actions, manage]), cfg, lang)
}

// ───────────────────────────── zone 3 ─────────────────────────────

pub fn minimized_menu_items(window: WindowId, cfg: &Config, lang: Language) -> Vec<MenuItem> {
    let s = dockcraft_core::i18n::strings(lang);
    with_dock_submenu(vec![MenuItem::cmd(s.menu_restore_win, MenuCommand::ActivateWindow(window)), MenuItem::cmd(s.menu_close_win, MenuCommand::CloseWindow(window))], cfg, lang)
}

pub fn stack_menu_items(key: String, folder: Option<PathBuf>, display: StackDisplay, cfg: &Config, lang: Language) -> Vec<MenuItem> {
    let s = dockcraft_core::i18n::strings(lang);
    let modes = vec![
        MenuItem::cmd(s.stack_fan, MenuCommand::SetStackDisplay { key: key.clone(), display: StackDisplay::Fan }).radio(display == StackDisplay::Fan),
        MenuItem::cmd(s.stack_grid, MenuCommand::SetStackDisplay { key: key.clone(), display: StackDisplay::Grid }).radio(display == StackDisplay::Grid),
        MenuItem::cmd(s.stack_list, MenuCommand::SetStackDisplay { key: key.clone(), display: StackDisplay::List }).radio(display == StackDisplay::List),
    ];
    let open = MenuItem::cmd(s.menu_open_fm, MenuCommand::OpenFolder(folder.clone().unwrap_or_default()));
    let actions = vec![if folder.is_some() { open } else { open.disabled() }, MenuItem::cmd(s.menu_remove_stack, MenuCommand::RemoveStack(key))];
    with_dock_submenu(join_groups(vec![modes, actions]), cfg, lang)
}

pub fn trash_menu_items(is_empty: bool, cfg: &Config, lang: Language) -> Vec<MenuItem> {
    // « Confirmation rapide » : l'effacement définitif est derrière un sous-menu de confirmation explicite.
    let s = dockcraft_core::i18n::strings(lang);
    let mut empty = MenuItem::submenu(s.empty_trash, vec![MenuItem::cmd(s.confirm_trash, MenuCommand::EmptyTrash)]);
    if is_empty {
        empty = empty.disabled();
    }
    with_dock_submenu(vec![MenuItem::cmd(s.open_trash, MenuCommand::OpenTrash), empty], cfg, lang)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Résumé lisible du premier niveau : libellé, « ▸ » pour un sous-menu, « — » / « ══ » pour les séparateurs.
    fn shape(items: &[MenuItem]) -> Vec<String> {
        items
            .iter()
            .map(|i| match i {
                MenuItem::Separator => "—".to_owned(),
                MenuItem::DoubleSeparator => "══".to_owned(),
                MenuItem::Command { label, .. } => label.clone(),
                MenuItem::Submenu { label, .. } => format!("{label} ▸"),
            })
            .collect()
    }

    fn cfg() -> Config {
        Config::default()
    }

    fn win(id: u64, title: &str, minimized: bool, active: bool) -> WindowEntry {
        WindowEntry { id: WindowId(id), title: title.into(), minimized, active }
    }

    fn no_stray_separators(items: &[MenuItem]) {
        assert!(!matches!(items.first(), Some(MenuItem::Separator | MenuItem::DoubleSeparator)), "séparateur en tête");
        assert!(!matches!(items.last(), Some(MenuItem::Separator | MenuItem::DoubleSeparator)), "séparateur en queue");
        for w in items.windows(2) {
            assert!(!(matches!(w[0], MenuItem::Separator | MenuItem::DoubleSeparator) && matches!(w[1], MenuItem::Separator | MenuItem::DoubleSeparator)), "séparateurs consécutifs");
        }
        for it in items {
            if let MenuItem::Submenu { items, .. } = it {
                no_stray_separators(items);
            }
        }
    }

    #[test]
    fn global_menu_matches_the_specification() {
        let items = dock_global_menu_items(&cfg(), Language::Fr);
        assert_eq!(
            shape(&items),
            [
                "Agrandissement",
                "Masquage automatique",
                "Position à l'écran ▸",
                "Réduire dans l'icône de l'application",
                "—",
                "Ajouter un dossier…",
                "—",
                "Réglages du Dock…",
                "Recharger la configuration",
                "Quitter DockCraft"
            ]
        );
        let MenuItem::Submenu { items: pos, .. } = &items[2] else { panic!() };
        assert_eq!(shape(pos), ["Haut", "Bas", "Gauche", "Droite"]);
        assert!(matches!(&pos[0], MenuItem::Command { mark: Mark::Radio(false), .. }) && matches!(&pos[1], MenuItem::Command { mark: Mark::Radio(true), .. }), "Bas est la position par défaut");
        assert!(matches!(&items[0], MenuItem::Command { mark: Mark::Check(true), .. }), "agrandissement actif par défaut");
        let mut c = cfg();
        c.dock.hide_mode = HideMode::IntelligentDodge;
        c.dock.magnification_enabled = false;
        let items = dock_global_menu_items(&c, Language::Fr);
        assert!(matches!(&items[0], MenuItem::Command { mark: Mark::Check(false), .. }));
        assert!(matches!(&items[1], MenuItem::Command { mark: Mark::Check(true), .. }), "tout mode ≠ AlwaysVisible compte comme masquage automatique");
    }

    #[test]
    fn every_icon_menu_ends_with_a_double_separator_then_the_dock_submenu() {
        let menus = vec![
            launcher_menu_items(vec![], &cfg(), Language::Fr),
            app_menu_items(&AppMenuData { app_id: Some("a.desktop".into()), windows: vec![], actions: vec![], pinned: true }, &cfg(), Language::Fr),
            minimized_menu_items(WindowId(1), &cfg(), Language::Fr),
            stack_menu_items("stack:~/Downloads".into(), Some("/x".into()), StackDisplay::Fan, &cfg(), Language::Fr),
            trash_menu_items(false, &cfg(), Language::Fr),
        ];
        for m in menus {
            let n = m.len();
            assert_eq!(m[n - 2], MenuItem::DoubleSeparator, "{:?}", shape(&m));
            let MenuItem::Submenu { label, items, .. } = &m[n - 1] else { panic!("{:?}", shape(&m)) };
            assert_eq!(label, "DockCraft");
            assert_eq!(*items, dock_global_menu_items(&cfg(), Language::Fr), "le même menu global, réutilisé");
            no_stray_separators(&m);
        }
    }

    #[test]
    fn app_menu_for_a_running_app_lists_windows_actions_then_management() {
        let d = AppMenuData {
            app_id: Some("firefox.desktop".into()),
            windows: vec![win(1, "Mozilla Firefox", false, true), win(2, "Un titre extrêmement long qui dépasse largement quarante caractères", false, false), win(3, "Réduite", true, false)],
            actions: vec![("new-window".into(), "Nouvelle fenêtre".into()), ("private-window".into(), "Nouvelle fenêtre de navigation privée".into())],
            pinned: false,
        };
        let items = app_menu_items(&d, &cfg(), Language::Fr);
        let s = shape(&items);
        assert_eq!(&s[..1], ["Mozilla Firefox"]);
        assert_eq!(s[1].chars().count(), MAX_TITLE_CHARS, "titre tronqué à 40 caractères, ellipse comprise");
        assert!(s[1].starts_with("Un titre extrêmement long") && s[1].ends_with('…'));
        assert_eq!(s[2], "Réduite");
        assert_eq!(&s[3..], ["—", "Nouvelle fenêtre", "Nouvelle fenêtre de navigation privée", "—", "Garder dans le Dock", "Réduire toutes les fenêtres", "Quitter", "══", "DockCraft ▸"]);
        assert!(matches!(&items[0], MenuItem::Command { mark: Mark::Check(true), command: MenuCommand::ActivateWindow(WindowId(1)), .. }), "✓ sur la fenêtre active");
        assert!(matches!(&items[2], MenuItem::Command { mark: Mark::Minimized, .. }), "pictogramme sur la fenêtre réduite");
        let MenuItem::Command { command: MenuCommand::MinimizeWindows(ids), .. } = &items[8] else { panic!() };
        assert_eq!(ids, &[WindowId(1), WindowId(2)], "seules les fenêtres visibles sont réduites");
        let MenuItem::Command { command: MenuCommand::CloseWindows(ids), .. } = &items[9] else { panic!() };
        assert_eq!(ids.len(), 3, "Quitter ferme toutes les fenêtres");
        assert!(matches!(&items[4], MenuItem::Command { command: MenuCommand::LaunchAction { app_id, action }, .. } if app_id == "firefox.desktop" && action == "new-window"));
        no_stray_separators(&items);
    }

    #[test]
    fn app_menu_hides_inapplicable_entries() {
        // Pas lancée : ni « Réduire toutes » ni « Quitter », et pas de séparateur parasite.
        let idle = AppMenuData { app_id: Some("a.desktop".into()), windows: vec![], actions: vec![("n".into(), "Nouvelle fenêtre".into())], pinned: true };
        assert_eq!(shape(&app_menu_items(&idle, &cfg(), Language::Fr)), ["Nouvelle fenêtre", "—", "Garder dans le Dock", "══", "DockCraft ▸"]);
        assert!(
            matches!(&app_menu_items(&idle, &cfg(), Language::Fr)[2], MenuItem::Command { mark: Mark::Check(true), command: MenuCommand::SetPinned { pinned: false, .. }, .. }),
            "cochée → décocher retire l'épingle"
        );
        // Toutes réduites : « Quitter » oui, « Réduire toutes » non.
        let all_min = AppMenuData { app_id: Some("a.desktop".into()), windows: vec![win(1, "x", true, false)], actions: vec![], pinned: false };
        assert_eq!(shape(&app_menu_items(&all_min, &cfg(), Language::Fr)), ["x", "—", "Garder dans le Dock", "Quitter", "══", "DockCraft ▸"]);
        // Fenêtre sans .desktop : on ne peut ni épingler ni lancer d'action.
        let orphan = AppMenuData { app_id: None, windows: vec![win(1, "xterm", false, false)], actions: vec![("n".into(), "Nouvelle".into())], pinned: false };
        let items = app_menu_items(&orphan, &cfg(), Language::Fr);
        assert!(!shape(&items).contains(&"Nouvelle".to_owned()));
        assert!(matches!(&items[2], MenuItem::Command { enabled: false, .. }), "« Garder dans le Dock » grisé");
    }

    #[test]
    fn titles_are_truncated_and_never_empty() {
        assert_eq!(truncate_title("court", 40), "court");
        assert_eq!(truncate_title(&"é".repeat(41), 40).chars().count(), 40);
        assert!(truncate_title(&"a".repeat(50), 40).ends_with('…'));
        assert_eq!(truncate_title("   ", 40), "(sans titre)");
    }

    #[test]
    fn launcher_menu_groups_apps_by_category() {
        let cats = vec![
            CategoryData { label: "Internet", apps: vec![AppEntryData { id: "firefox.desktop".into(), name: "Firefox".into(), icon: Some("firefox".into()) }] },
            CategoryData { label: "Graphisme", apps: vec![AppEntryData { id: "gimp.desktop".into(), name: "GIMP".into(), icon: None }] },
        ];
        let items = launcher_menu_items(cats, &cfg(), Language::Fr);
        assert_eq!(shape(&items), ["Ouvrir le lanceur d'applications", "—", "Catégories ▸", "Rafraîchir la liste des applications", "══", "DockCraft ▸"]);
        let MenuItem::Submenu { items: cats, enabled, .. } = &items[2] else { panic!() };
        assert!(enabled);
        assert_eq!(shape(cats), ["Internet ▸", "Graphisme ▸"]);
        let MenuItem::Submenu { items: apps, .. } = &cats[1] else { panic!() };
        assert!(
            matches!(&apps[0], MenuItem::Command { command: MenuCommand::LaunchApp(id), icon: Some(IconRef::Named(i)), .. } if id == "gimp.desktop" && i == "application-x-executable"),
            "repli d'icône"
        );
        assert!(matches!(&launcher_menu_items(vec![], &cfg(), Language::Fr)[2], MenuItem::Submenu { enabled: false, .. }), "aucune appli : Catégories grisé");
    }

    #[test]
    fn zone_3_menus_match_the_specification() {
        assert_eq!(shape(&minimized_menu_items(WindowId(7), &cfg(), Language::Fr)), ["Restaurer la fenêtre", "Fermer la fenêtre", "══", "DockCraft ▸"]);
        assert_eq!(
            shape(&stack_menu_items("stack:~/Downloads".into(), Some("/home/u/Downloads".into()), StackDisplay::Fan, &cfg(), Language::Fr)),
            ["Éventail", "Grille", "Liste", "—", "Ouvrir dans le gestionnaire de fichiers", "Retirer du Dock", "══", "DockCraft ▸"]
        );
        let full = trash_menu_items(false, &cfg(), Language::Fr);
        assert_eq!(shape(&full), ["Ouvrir la Corbeille", "Vider la Corbeille ▸", "══", "DockCraft ▸"]);
        let MenuItem::Submenu { items, enabled: true, .. } = &full[1] else { panic!() };
        assert!(matches!(&items[0], MenuItem::Command { command: MenuCommand::EmptyTrash, .. }), "confirmation explicite avant l'effacement");
        assert!(matches!(&trash_menu_items(true, &cfg(), Language::Fr)[1], MenuItem::Submenu { enabled: false, .. }), "corbeille vide : rien à vider");
    }
}
