//! Traductions chargées depuis des fichiers `<code>.toml`.
//!
//! L'anglais (référence) et le français sont embarqués dans le binaire : ils restent disponibles sans aucun fichier
//! installé. Un fichier externe complète ou remplace les textes, clé par clé ; une clé absente ou vide reprend l'anglais.
//!
//! Tout est lu **une seule fois**, au premier appel : [`strings`] ne touche jamais le disque ensuite et peut être
//! appelé à chaque image. Un fichier ajouté ou modifié est pris en compte au prochain démarrage.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

const EMBEDDED_EN: &str = include_str!("../../../locales/en.toml");
const EMBEDDED_FR: &str = include_str!("../../../locales/fr.toml");

/// Texte contenant le marqueur `{n}`, appelé comme une fonction : `(s.items_count)(3)`.
pub type Template = Box<dyn Fn(usize) -> String + Send + Sync>;

/// Langue installée, telle que proposée dans les préférences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocaleMeta {
    /// Code normalisé, celui écrit dans `config.toml` : `en`, `fr`, `pt-br`…
    pub code: String,
    /// Nom de la langue dans cette langue (`[meta] name`).
    pub name: String,
}

macro_rules! define_strings {
    (text: [$($text:ident),* $(,)?], templates: [$($tpl:ident),* $(,)?]) => {
        pub struct Strings {
            $(pub $text: &'static str,)*
            $(pub $tpl: Template,)*
        }

        impl Strings {
            /// La table est lue une fois par langue : les textes sont volontairement conservés jusqu'à la fin du programme.
            fn from_map(map: &BTreeMap<String, String>) -> Self {
                let get = |key: &str| map.get(key).cloned().unwrap_or_default();
                Self {
                    $($text: Box::leak(get(stringify!($text)).into_boxed_str()),)*
                    $($tpl: template(get(stringify!($tpl))),)*
                }
            }
        }

        #[cfg(test)]
        const KEYS: &[&str] = &[$(stringify!($text),)* $(stringify!($tpl),)*];
    };
}

define_strings! {
    text: [
        applications, trash, empty_trash, open_trash, confirm_trash, pos_top, pos_bottom, pos_left, pos_right, hide_always, hide_auto,
        hide_intelligent, theme_auto, theme_light, theme_dark, stack_fan, stack_grid, stack_list, menu_magnification, menu_autohide, menu_position,
        menu_minimize_to_app, menu_add_stack, menu_prefs, menu_reload, menu_quit, preview_off, preview_list, preview_thumbnails, menu_categories,
        menu_open_launcher, menu_refresh_apps, menu_keep_in_dock, menu_minimize_all, menu_quit_app, menu_restore_win, menu_close_win, menu_open_fm,
        menu_remove_stack, tab_appearance, tab_position, tab_windows, tab_advanced, section_icons, label_icon_size, hint_icon_size,
        label_magnification, hint_magnification, label_zoom, section_shelf, label_opacity, hint_opacity, label_theme, section_indicators,
        label_active_dots, hint_active_dots, label_badges, hint_badges, section_startup, label_autostart, hint_autostart, section_render,
        label_render, hint_render, hint_render_restart, warn_render_wgpu, section_edge, section_monitor, label_monitor, hint_monitor, section_hide,
        label_hide_mode, label_reveal_delay, hint_reveal_delay, section_zones, label_recent_apps, label_strict_zones, hint_strict_zones,
        section_windows, label_minimize_to_app, hint_minimize_to_app, label_active_click, hint_active_click, click_none, click_minimize_active,
        click_minimize_all, label_window_list, hint_window_list, section_config_file, hint_config_file, btn_open_editor, btn_copy_path,
        section_remote, label_socket, status_listening, status_inactive, section_reset, hint_reset, btn_reset, btn_confirm_reset, btn_cancel,
        label_language, lang_auto, lang_fr, lang_en, section_about, about_desc, label_author, label_version, btn_github, btn_report_bug,
        btn_copy_sysinfo, search_hint, no_apps, stack_empty,
        category_development,
        category_internet,
        category_multimedia,
        category_graphics,
        category_office,
        category_education,
        category_games,
        category_science,
        category_system,
        category_settings,
        category_utilities,
        category_other,
        file_explorer,
        monitor_unnamed,
        monitor_primary,
        hint_hide_always,
        hint_hide_auto,
        hint_hide_intelligent,
        wayland_no_dodge,
        wayland_no_thumbnails,
        dock_position,
        backend_line,
        pick_folder_title,
        save_failed,
    ],
    templates: [items_count, view_items_in_fm, recent_apps_hint, monitor_absent]
}

fn template(pattern: String) -> Template {
    Box::new(move |n| pattern.replace("{n}", &n.to_string()))
}

#[derive(Default)]
struct LocaleFile {
    name: Option<String>,
    strings: BTreeMap<String, String>,
}

/// Lit `[meta] name` et `[strings]`. Les valeurs vides ou non textuelles sont ignorées (repli sur la couche inférieure).
fn parse_locale(text: &str) -> Result<LocaleFile, toml::de::Error> {
    let table: toml::Table = toml::from_str(text)?;
    let name = table.get("meta").and_then(|m| m.get("name")).and_then(toml::Value::as_str).filter(|n| !n.trim().is_empty()).map(str::to_owned);
    let strings = table
        .get("strings")
        .and_then(toml::Value::as_table)
        .map(|t| t.iter().filter_map(|(k, v)| v.as_str().filter(|v| !v.trim().is_empty()).map(|v| (k.clone(), v.to_owned()))).collect())
        .unwrap_or_default();
    Ok(LocaleFile { name, strings })
}

/// `pt_BR` → `pt-br`. `None` si ce n'est pas un code de langue plausible.
pub(crate) fn normalize_code(code: &str) -> Option<String> {
    let code = code.trim().replace('_', "-").to_ascii_lowercase();
    let valid = (2..=16).contains(&code.len()) && code != "auto" && code != "posix" && code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    valid.then_some(code)
}

/// Dossiers de traductions, du plus prioritaire au moins prioritaire.
fn locale_dirs() -> Vec<PathBuf> {
    let user = [dirs::config_dir(), dirs::data_dir()].into_iter().flatten().map(|d| d.join("dockcraft").join("locales"));
    let system = ["/usr/local/share/dockcraft/locales", "/usr/share/dockcraft/locales", "./locales"].map(PathBuf::from);
    // À côté de l'exécutable : archive portable et installation Windows, où le dossier courant est quelconque.
    let beside_exe = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|d| d.join("locales")));
    user.chain(system).chain(beside_exe).collect()
}

struct Loaded {
    meta: LocaleMeta,
    strings: Strings,
}

/// Fusionne les couches : anglais embarqué < français embarqué < fichiers, du moins au plus prioritaire.
fn load(dirs: &[PathBuf]) -> Vec<Loaded> {
    let builtin = |text| parse_locale(text).unwrap_or_default();
    let mut files = BTreeMap::from([("en".to_owned(), builtin(EMBEDDED_EN)), ("fr".to_owned(), builtin(EMBEDDED_FR))]);
    let english = files["en"].strings.clone();

    for dir in dirs.iter().rev() {
        for (code, path) in locale_paths(dir) {
            match fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| parse_locale(&t).map_err(|e| e.to_string())) {
                Ok(file) => {
                    let entry = files.entry(code).or_default();
                    entry.name = file.name.or(entry.name.take());
                    entry.strings.extend(file.strings);
                }
                Err(e) => warn_invalid(&path, &e),
            }
        }
    }

    let mut loaded: Vec<Loaded> = files
        .into_iter()
        .map(|(code, file)| {
            let mut map = english.clone();
            map.extend(file.strings);
            let name = file.name.unwrap_or_else(|| code.clone());
            Loaded { meta: LocaleMeta { code, name }, strings: Strings::from_map(&map) }
        })
        .collect();
    loaded.sort_by_cached_key(|l| l.meta.name.to_lowercase());
    loaded
}

/// Les `<code>.toml` d'un dossier (absent ou illisible : aucun), avec leur code normalisé.
fn locale_paths(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut paths: Vec<(String, PathBuf)> =
        entries.flatten().map(|e| e.path()).filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "toml")).filter_map(|p| Some((normalize_code(p.file_stem()?.to_str()?)?, p))).collect();
    paths.sort();
    paths
}

fn warn_invalid(path: &Path, error: &str) {
    #[cfg(unix)]
    tracing::warn!("traduction ignorée {}: {error}", path.display());
    #[cfg(not(unix))]
    eprintln!("traduction ignorée {}: {error}", path.display());
}

fn registry() -> &'static [Loaded] {
    static REGISTRY: OnceLock<Vec<Loaded>> = OnceLock::new();
    REGISTRY.get_or_init(|| load(&locale_dirs()))
}

fn find(code: &str) -> Option<&'static Loaded> {
    registry().iter().find(|l| l.meta.code == code)
}

fn english() -> &'static Loaded {
    // `load` insère toujours « en ».
    find("en").expect("l'anglais est embarqué")
}

/// Première langue installée parmi celles du système, sinon l'anglais. Détectée une seule fois.
fn detected() -> &'static Loaded {
    static DETECTED: OnceLock<&'static Loaded> = OnceLock::new();
    DETECTED.get_or_init(|| crate::config::system_languages().iter().find_map(|code| find(code)).unwrap_or_else(english))
}

/// `None` (ou `"auto"`) : langue du système. Code sans traduction installée : anglais.
fn resolve(language: &Option<String>) -> &'static Loaded {
    match language.as_deref() {
        None => detected(),
        // Chemin courant, sans allocation : le code lu dans la configuration est déjà normalisé.
        Some(code) => find(code).unwrap_or_else(|| match normalize_code(code) {
            Some(code) => find(&code).unwrap_or_else(english),
            None if code.eq_ignore_ascii_case("auto") => detected(),
            None => english(),
        }),
    }
}

/// Textes de la langue demandée.
pub fn strings(language: &Option<String>) -> &'static Strings {
    &resolve(language).strings
}

/// `title` est-il celui de la fenêtre des préférences, dans l'une des langues installées ? Les backends masquent les
/// fenêtres du Dock sauf celle-ci.
pub fn is_prefs_title(title: &str) -> bool {
    registry().iter().any(|l| title.contains(l.strings.menu_prefs.trim_end_matches(['…', '.', ' '])))
}

/// Toutes les langues disponibles, triées par nom. Contient toujours `en`.
pub fn available_locales() -> Vec<LocaleMeta> {
    registry().iter().map(|l| l.meta.clone()).collect()
}

/// Langue retenue par la détection automatique.
pub fn detected_locale() -> &'static LocaleMeta {
    &detected().meta
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn french_has_every_english_key_and_none_is_empty() {
        let en = parse_locale(EMBEDDED_EN).expect("en.toml valide");
        let fr = parse_locale(EMBEDDED_FR).expect("fr.toml valide");
        // `parse_locale` écarte les valeurs vides : une clé vide apparaît donc comme absente.
        let missing: Vec<_> = en.strings.keys().filter(|k| !fr.strings.contains_key(*k)).collect();
        assert!(missing.is_empty(), "absentes ou vides dans fr.toml : {missing:?}");
        // La référence couvre exactement les champs de `Strings`.
        let mut expected: Vec<&str> = KEYS.to_vec();
        expected.sort_unstable();
        assert_eq!(en.strings.keys().map(String::as_str).collect::<Vec<_>>(), expected);
        for key in ["items_count", "view_items_in_fm", "recent_apps_hint", "monitor_absent"] {
            assert!(en.strings[key].contains("{n}") && fr.strings[key].contains("{n}"), "{key} sans {{n}}");
        }
        for (key, marker) in [("dock_position", "{value}"), ("backend_line", "{backend}"), ("save_failed", "{msg}")] {
            assert!(en.strings[key].contains(marker) && fr.strings[key].contains(marker), "{key} sans {marker}");
        }
    }

    #[test]
    fn german_and_spanish_have_every_key_and_marker() {
        // `lang_de` / `lang_es` ne sont lues par aucun champ de `Strings` : tolérées.
        const UNUSED: [&str; 2] = ["lang_de", "lang_es"];
        let en = parse_locale(EMBEDDED_EN).expect("en.toml valide");
        for (code, text) in [("de", include_str!("../../../locales/de.toml")), ("es", include_str!("../../../locales/es.toml"))] {
            let locale = parse_locale(text).unwrap_or_else(|e| panic!("{code}.toml invalide : {e}"));
            let missing: Vec<_> = KEYS.iter().filter(|k| !locale.strings.contains_key(**k)).collect();
            assert!(missing.is_empty(), "absentes ou vides dans {code}.toml : {missing:?}");
            let unknown: Vec<_> = locale.strings.keys().filter(|k| !KEYS.contains(&k.as_str()) && !UNUSED.contains(&k.as_str())).collect();
            assert!(unknown.is_empty(), "inconnues dans {code}.toml : {unknown:?}");
            for key in KEYS {
                for marker in ["{n}", "{value}", "{backend}", "{msg}"] {
                    assert_eq!(locale.strings[*key].contains(marker), en.strings[*key].contains(marker), "{code}.toml : marqueur {marker} de {key}");
                }
            }
        }
    }

    #[test]
    fn external_files_are_layered_over_the_embedded_english() {
        let root = std::env::temp_dir().join(format!("dockcraft-i18n-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (user, system) = (root.join("user"), root.join("system"));
        fs::create_dir_all(&user).unwrap();
        fs::create_dir_all(&system).unwrap();
        fs::write(system.join("de.toml"), "[meta]\nname = \"Deutsch\"\n[strings]\ntrash = \"Papierkorb\"\npos_top = \"Oben\"\nitems_count = \"{n} Elemente\"\n").unwrap();
        fs::write(user.join("de.toml"), "[strings]\ntrash = \"Müll\"\npos_top = \"\"\n").unwrap();
        fs::write(user.join("es.toml"), "[strings\n").unwrap();

        let loaded = load(&[user, system]);
        let codes: Vec<_> = loaded.iter().map(|l| l.meta.code.as_str()).collect();
        assert_eq!(codes, ["de", "en", "fr"], "fichier invalide ignoré, liste triée par nom");
        let de = &loaded[0];
        assert_eq!(de.meta.name, "Deutsch");
        assert_eq!((de.strings.trash, de.strings.pos_top), ("Müll", "Oben"), "priorité par clé ; une valeur vide ne masque rien");
        assert_eq!(de.strings.pos_left, "Left", "clé absente : anglais");
        assert_eq!((de.strings.items_count)(3), "3 Elemente");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn codes_are_normalized_and_unknown_ones_fall_back_to_english() {
        assert_eq!(normalize_code("pt_BR").as_deref(), Some("pt-br"));
        for bad in ["", "c", "auto", "../x", "POSIX"] {
            assert_eq!(normalize_code(bad), None, "{bad}");
        }
        assert_eq!(strings(&Some("zz".into())).trash, strings(&Some("en".into())).trash);
        assert!(available_locales().iter().any(|l| l.code == "en"));
        for title in ["Dock Settings…", "Réglages du Dock…"] {
            assert!(is_prefs_title(title), "{title}");
        }
        assert!(!is_prefs_title("DockCraft preview"));
    }
}
