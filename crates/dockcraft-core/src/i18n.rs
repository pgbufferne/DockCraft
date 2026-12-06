use crate::config::{Language, ResolvedLang};

pub struct Strings {
    // ── Labels généraux ──
    pub applications: &'static str,
    pub trash: &'static str,
    pub empty_trash: &'static str,
    pub open_trash: &'static str,
    pub confirm_trash: &'static str,

     // ── Positions ──
    pub pos_top: &'static str,
    pub pos_bottom: &'static str,
    pub pos_left: &'static str,
    pub pos_right: &'static str,


    // ── Modes de masquage ──
    pub hide_always: &'static str,
    pub hide_auto: &'static str,
    pub hide_intelligent: &'static str,

    // ── Thèmes ──
    pub theme_auto: &'static str,
    pub theme_light: &'static str,
    pub theme_dark: &'static str,

    // ── Affichage des piles ──
    pub stack_fan: &'static str,
    pub stack_grid: &'static str,
    pub stack_list: &'static str,

    // ── Menu Global ──
    pub menu_magnification: &'static str,
    pub menu_autohide: &'static str,
    pub menu_position: &'static str,
    pub menu_minimize_to_app: &'static str,
    pub menu_add_stack: &'static str,
    pub menu_prefs: &'static str,
    pub menu_reload: &'static str,
    pub menu_quit: &'static str,

    pub preview_off: &'static str,
    pub preview_list: &'static str,
    pub preview_thumbnails: &'static str,

    // ── Menu Lanceur ──
    pub menu_categories: &'static str,
    pub menu_open_launcher: &'static str,
    pub menu_refresh_apps: &'static str,

    // ── Menu App ──
    pub menu_keep_in_dock: &'static str,
    pub menu_minimize_all: &'static str,
    pub menu_quit_app: &'static str,
    pub menu_restore_win: &'static str,
    pub menu_close_win: &'static str,

    // ── Menu Piles ──
    pub menu_open_fm: &'static str,
    pub menu_remove_stack: &'static str,

    // ── Réglages ──
    pub tab_appearance: &'static str,
    pub tab_position: &'static str,
    pub tab_windows: &'static str,
    pub tab_advanced: &'static str,

    pub section_icons: &'static str,
    pub label_icon_size: &'static str,
    pub hint_icon_size: &'static str,
    pub label_magnification: &'static str,
    pub hint_magnification: &'static str,
    pub label_zoom: &'static str,
    pub section_shelf: &'static str,
    pub label_opacity: &'static str,
    pub hint_opacity: &'static str,
    pub label_theme: &'static str,
    pub section_indicators: &'static str,
    pub label_active_dots: &'static str,
    pub hint_active_dots: &'static str,
    pub label_badges: &'static str,
    pub hint_badges: &'static str,

    pub section_startup: &'static str,
    pub label_autostart: &'static str,
    pub hint_autostart: &'static str,

    pub section_render: &'static str,
    pub label_render: &'static str,
    pub hint_render: &'static str,
    pub hint_render_restart: &'static str,
    pub warn_render_wgpu: &'static str,


    pub section_edge: &'static str,
    pub section_monitor: &'static str,
    pub label_monitor: &'static str,
    pub hint_monitor: &'static str,
    pub section_hide: &'static str,
    pub label_hide_mode: &'static str,
    pub label_reveal_delay: &'static str,
    pub hint_reveal_delay: &'static str,

    pub section_zones: &'static str,
    pub label_recent_apps: &'static str,
    pub label_strict_zones: &'static str,
    pub hint_strict_zones: &'static str,
    pub section_windows: &'static str,
    pub label_minimize_to_app: &'static str,
    pub hint_minimize_to_app: &'static str,

    pub label_active_click: &'static str,
    pub hint_active_click: &'static str,
    pub click_none: &'static str,
    pub click_minimize_active: &'static str,
    pub click_minimize_all: &'static str,

    pub label_window_list: &'static str,
    pub hint_window_list: &'static str,

    pub section_config_file: &'static str,
    pub hint_config_file: &'static str,
    pub btn_open_editor: &'static str,
    pub btn_copy_path: &'static str,
    pub section_remote: &'static str,
    pub label_socket: &'static str,
    pub status_listening: &'static str,
    pub status_inactive: &'static str,
    pub section_reset: &'static str,
    pub hint_reset: &'static str,
    pub btn_reset: &'static str,
    pub btn_confirm_reset: &'static str,
    pub btn_cancel: &'static str,

    pub label_language: &'static str,
    pub lang_auto: &'static str,
    pub lang_fr: &'static str,
    pub lang_en: &'static str,

    pub section_about: &'static str,
    pub about_desc: &'static str,
    pub label_author: &'static str,
    pub label_version: &'static str,
    pub btn_github: &'static str,
    pub btn_report_bug: &'static str,
    pub btn_copy_sysinfo: &'static str,

    // ── Lanceur ──
    pub search_hint: &'static str,
    pub no_apps: &'static str,

    // ── Piles (Popup) ──
    pub stack_empty: &'static str,

    // ── Fonctions de formatage ──
    pub items_count: fn(usize) -> String,
    pub view_items_in_fm: fn(usize) -> String,
    pub recent_apps_hint: fn(usize) -> String,
}

pub const FR: Strings = Strings {
    applications: "Applications",
    trash: "Corbeille",
    empty_trash: "Vider la Corbeille",
    open_trash: "Ouvrir la Corbeille",
    confirm_trash: "Confirmer la suppression définitive",

    pos_top: "Haut",
    pos_bottom: "Bas",
    pos_left: "Gauche",
    pos_right: "Droite",

    label_active_click: "Clic sur l'icône active",
    hint_active_click: "Action lorsqu'on clique sur une application déjà au premier plan",
    click_none: "Rien",
    click_minimize_active: "Réduire",
    click_minimize_all: "Tout réduire",


    hide_always: "Visible",
    hide_auto: "Auto",
    hide_intelligent: "Intelligent",

    theme_auto: "Auto",
    theme_light: "Clair",
    theme_dark: "Sombre",

    stack_fan: "Éventail",
    stack_grid: "Grille",
    stack_list: "Liste",

    menu_magnification: "Agrandissement",
    menu_autohide: "Masquage automatique",
    menu_position: "Position à l'écran",
    menu_minimize_to_app: "Réduire dans l'icône de l'application",
    menu_add_stack: "Ajouter un dossier…",
    menu_prefs: "Réglages du Dock…",
    menu_reload: "Recharger la configuration",
    menu_quit: "Quitter DockCraft",

    label_window_list: "Aperçu des fenêtres au survol",
    hint_window_list: "Afficher une liste interactive ou des miniatures des fenêtres ouvertes au survol",
    preview_off: "Désactivé",
    preview_list: "Liste",
    preview_thumbnails: "Miniatures",

    menu_categories: "Catégories",
    menu_open_launcher: "Ouvrir le lanceur d'applications",
    menu_refresh_apps: "Rafraîchir la liste des applications",

    menu_keep_in_dock: "Garder dans le Dock",
    menu_minimize_all: "Réduire toutes les fenêtres",
    menu_quit_app: "Quitter",
    menu_restore_win: "Restaurer la fenêtre",
    menu_close_win: "Fermer la fenêtre",

    menu_open_fm: "Ouvrir dans le gestionnaire de fichiers",
    menu_remove_stack: "Retirer du Dock",

    tab_appearance: "Apparence",
    tab_position: "Position",
    tab_windows: "Fenêtres & Zones",
    tab_advanced: "Avancé & CLI",

    section_icons: "Icônes",
    label_icon_size: "Taille des icônes",
    hint_icon_size: "Taille au repos, en points",
    label_magnification: "Agrandissement au survol",
    hint_magnification: "Courbe gaussienne centrée sur le curseur",
    label_zoom: "Zoom de l'agrandissement",
    section_shelf: "Socle",
    label_opacity: "Opacité",
    hint_opacity: "Translucidité du fond « verre »",
    label_theme: "Thème",
    section_indicators: "Indicateurs",
    label_active_dots: "Points des applications actives",
    hint_active_dots: "Petit point sous l'icône d'une application ouverte",
    label_badges: "Pastilles de notification",
    hint_badges: "Compteur rouge (dockcraft --badge <app> <n>)",


    section_startup: "Démarrage",
    label_autostart: "Lancer DockCraft au démarrage",
    hint_autostart: "Démarre automatiquement le Dock à l'ouverture de votre session",

    section_render: "Moteur de rendu",
    label_render: "Moteur graphique",
    hint_render: "Glow est léger et recommandé ; wgpu est la solution de secours",
    hint_render_restart: "Pris en compte au prochain démarrage du Dock.",
    warn_render_wgpu: "wgpu consomme nettement plus de mémoire. À réserver aux cas où glow pose problème (affichage noir ou absent).",

    section_edge: "Bord de l'écran",
    section_monitor: "Écran",
    label_monitor: "Moniteur",
    hint_monitor: "Le moniteur principal est toujours en premier",
    section_hide: "Masquage",
    label_hide_mode: "Mode",
    label_reveal_delay: "Délai d'apparition",
    hint_reveal_delay: "Temps passé au bord de l'écran avant la réapparition",

    section_zones: "Zones",
    label_recent_apps: "Applications récentes",
    label_strict_zones: "Zones strictes",
    hint_strict_zones: "Séparateurs entre apps, récentes et contenus (piles, corbeille). Désactivé : récentes fondues avec les apps",
    section_windows: "Fenêtres",
    label_minimize_to_app: "Réduire dans l'icône de l'application",
    hint_minimize_to_app: "Pas d'aperçu de fenêtre réduite en zone 3 : elle reste sur l'icône de son application",


    section_config_file: "Fichier de configuration",
    hint_config_file: "Les modifications du fichier sont rechargées à chaud ; celles faites ici y sont enregistrées automatiquement.",
    btn_open_editor: "Ouvrir dans l'éditeur système",
    btn_copy_path: "Copier le chemin",
    section_remote: "Contrôle à distance (CLI / MCP)",
    label_socket: "Socket JSON-RPC",
    status_listening: "à l'écoute",
    status_inactive: "inactif",
    section_reset: "Réinitialisation",
    hint_reset: "Tous les réglages reviennent aux valeurs par défaut. Les applications épinglées et les piles sont conservées.",
    btn_reset: "Réinitialiser par défaut…",
    btn_confirm_reset: "Confirmer la réinitialisation",
    btn_cancel: "Annuler",

    section_about: "À propos",
    about_desc: "Dock inspiré de macOS en Rust pur pour Linux et Windows.",
    label_author: "Auteur",
    label_version: "Version",
    btn_github: "Dépôt GitHub",
    btn_report_bug: "Signaler un bug…",
    btn_copy_sysinfo: "Copier les infos système",

    label_language: "Langue",
    lang_auto: "Auto",
    lang_fr: "Français",
    lang_en: "English",

    search_hint: "Rechercher une application…",
    no_apps: "Aucune application trouvée",

    stack_empty: "Dossier vide ou introuvable",

    items_count: |n| format!("{} élément(s)", n),
    view_items_in_fm: |n| format!("Voir les {} éléments dans le gestionnaire", n),
    recent_apps_hint: |n| format!("Jusqu'à {} applications ouvertes non épinglées, en zone 2", n),
};

pub const EN: Strings = Strings {
    applications: "Applications",
    trash: "Trash",
    empty_trash: "Empty Trash",
    open_trash: "Open Trash",
    confirm_trash: "Confirm permanent deletion",

    pos_top: "Top",
    pos_bottom: "Bottom",
    pos_left: "Left",
    pos_right: "Right",


    hide_always: "Always Visible",
    hide_auto: "Auto Hide",
    hide_intelligent: "Intelligent",

    theme_auto: "Auto",
    theme_light: "Light",
    theme_dark: "Dark",

    label_active_click: "Click on active icon",
    hint_active_click: "Action when clicking an application already in the foreground",
    click_none: "Nothing",
    click_minimize_active: "Minimize",
    click_minimize_all: "Minimize all",


    stack_fan: "Fan",
    stack_grid: "Grid",
    stack_list: "List",

    menu_magnification: "Magnification",
    menu_autohide: "Auto Hide",
    menu_position: "Screen Position",
    menu_minimize_to_app: "Minimize to application icon",
    menu_add_stack: "Add folder…",
    menu_prefs: "Dock Settings…",
    menu_reload: "Reload configuration",
    menu_quit: "Quit DockCraft",

    menu_categories: "Categories",
    menu_open_launcher: "Open Application Launcher",
    menu_refresh_apps: "Refresh application list",

    menu_keep_in_dock: "Keep in Dock",
    menu_minimize_all: "Minimize all windows",
    menu_quit_app: "Quit",
    menu_restore_win: "Restore window",
    menu_close_win: "Close window",

    menu_open_fm: "Open in File Manager",
    menu_remove_stack: "Remove from Dock",

    tab_appearance: "Appearance",
    tab_position: "Position",
    tab_windows: "Windows & Zones",
    tab_advanced: "Advanced & CLI",


    section_startup: "Startup",
    label_autostart: "Launch DockCraft at login",
    hint_autostart: "Automatically start the Dock when you log in",

    section_render: "Rendering engine",
    label_render: "Graphics engine",
    hint_render: "Glow is light and recommended; wgpu is the fallback",
    hint_render_restart: "Takes effect the next time the Dock starts.",
    warn_render_wgpu: "wgpu uses much more memory. Use it only if glow causes problems (black or missing display).",

    section_icons: "Icons",
    label_icon_size: "Icon size",
    hint_icon_size: "Rest size, in points",
    label_magnification: "Magnification on hover",
    hint_magnification: "Gaussian curve centered on cursor",
    label_zoom: "Magnification zoom",
    section_shelf: "Shelf",
    label_opacity: "Opacity",
    hint_opacity: "Translucency of the 'glass' background",
    label_theme: "Theme",
    section_indicators: "Indicators",
    label_active_dots: "Active application dots",
    hint_active_dots: "Small dot under an open application's icon",
    label_badges: "Notification badges",
    hint_badges: "Red counter (dockcraft --badge <app> <n>)",

    section_about: "About",
    about_desc: "macOS-inspired dock written in pure Rust for Linux and Windows.",
    label_author: "Author",
    label_version: "Version",
    btn_github: "GitHub Repository",
    btn_report_bug: "Report a bug…",
    btn_copy_sysinfo: "Copy system info",

    label_window_list: "Window preview on hover",
    hint_window_list: "Show an interactive list or live thumbnails of open windows when hovering",
    preview_off: "Off",
    preview_list: "List",
    preview_thumbnails: "Thumbnails",

    section_edge: "Screen edge",
    section_monitor: "Monitor",
    label_monitor: "Monitor",
    hint_monitor: "The primary monitor is always first",
    section_hide: "Hiding",
    label_hide_mode: "Mode",
    label_reveal_delay: "Reveal delay",
    hint_reveal_delay: "Time spent at the screen edge before reappearing",

    section_zones: "Zones",
    label_recent_apps: "Recent applications",
    label_strict_zones: "Strict zones",
    hint_strict_zones: "Separators between apps, recent and contents (stacks, trash). Disabled: recent merged with apps",
    section_windows: "Windows",
    label_minimize_to_app: "Minimize to application icon",
    hint_minimize_to_app: "No preview for minimized window in zone 3: it stays on its application's icon",



    section_config_file: "Configuration file",
    hint_config_file: "File modifications are reloaded on the fly; those made here are automatically saved.",
    btn_open_editor: "Open in system editor",
    btn_copy_path: "Copy path",
    section_remote: "Remote control (CLI / MCP)",
    label_socket: "JSON-RPC Socket",
    status_listening: "listening",
    status_inactive: "inactive",
    section_reset: "Reset",
    hint_reset: "All settings return to default values. Pinned applications and stacks are kept.",
    btn_reset: "Reset to default…",
    btn_confirm_reset: "Confirm reset",
    btn_cancel: "Cancel",

    label_language: "Language",
    lang_auto: "Auto",
    lang_fr: "Français",
    lang_en: "English",

    search_hint: "Search for an application…",
    no_apps: "No applications found",

    stack_empty: "Folder empty or not found",

    items_count: |n| format!("{} item(s)", n),
    view_items_in_fm: |n| format!("See the {} items in the manager", n),
    recent_apps_hint: |n| format!("Up to {} open non-pinned applications, in zone 2", n),
};

pub fn strings(lang: Language) -> &'static Strings {
    match lang.resolve() {
        ResolvedLang::Fr => &FR,
        ResolvedLang::En => &EN,
    }
}
