//! Configuration locale `~/.config/dockcraft/config.toml`, synchronisée dans les deux sens.
//!
//! * [`Config`] / [`DockConfig`] : modèle sérialisable (serde + TOML). Chaque champ a une valeur par
//!   défaut ; un fichier partiel, ou écrit par une version précédente, reste valide (les clés inconnues
//!   sont ignorées, les valeurs hors plage sont ramenées dans la plage par [`Config::sanitize`]).
//! * [`Config::save_atomic`] : fichier temporaire + `fsync` + `rename` — un lecteur ne voit jamais
//!   un fichier à moitié écrit.
//! * [`ConfigStore`] : deux threads dormants (zéro CPU au repos).
//!   - *sauvegarde* : regroupe les changements de l'UI (debounce de 200 ms) puis écrit ;
//!   - *surveillance* : `notify` (inotify) observe le **dossier** — un éditeur ou notre propre écriture
//!     atomique *remplace* le fichier, ce qu'une surveillance du fichier seul manquerait — puis recharge,
//!     ignore l'écho de nos propres écritures et signale les fichiers invalides sans perdre la config courante.

use std::{
    fs, io,
    ops::RangeInclusive,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

use notify::{EventKind, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};

use crate::model::AppId;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot access {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("invalid TOML in {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("TOML serialization: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("cannot watch the configuration file: {0}")]
    Watch(String),
}

// ───────────────────────────── énumérations ─────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockPosition {
    Top,
    #[default]
    Bottom,
    Left,
    Right,
}

/// Langues du système par ordre de préférence (`["fr-fr", "fr"]`), d'après `LC_ALL` > `LC_MESSAGES` > `LANG`.
#[cfg(target_os = "linux")]
pub(crate) fn system_languages() -> Vec<String> {
    lang_from_posix_env(|name| std::env::var(name).ok())
}

/// Langues du système, d'après les paramètres régionaux de l'utilisateur (Registre Windows).
#[cfg(target_os = "windows")]
pub(crate) fn system_languages() -> Vec<String> {
    use std::{os::windows::process::CommandExt, process::Command};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    Command::new("reg")
        .args(["query", r"HKCU\Control Panel\International", "/v", "LocaleName"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()
        .and_then(|out| locale_from_reg_output(&String::from_utf8_lossy(&out.stdout)))
        .map(|tag| locale_tag_candidates(&tag))
        .unwrap_or_default()
}

/// Autres systèmes : pas de détection (anglais).
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
pub(crate) fn system_languages() -> Vec<String> {
    Vec::new()
}

/// `fr_FR.UTF-8` → `["fr-fr", "fr"]` ; `fr@euro` → `["fr"]` ; `C` / `POSIX` → rien.
/// La région est essayée d'abord (`pt-br.toml`), puis la langue seule. « fur_IT » (frioulan) n'est pas du français.
#[cfg_attr(not(any(target_os = "linux", target_os = "windows", test)), allow(dead_code))]
fn locale_tag_candidates(tag: &str) -> Vec<String> {
    let base = tag.trim().split(['.', '@']).next().unwrap_or_default();
    let Some(full) = crate::i18n::normalize_code(base) else { return Vec::new() };
    match full.split_once('-') {
        Some((language, _)) => {
            let language = language.to_owned();
            vec![full, language]
        }
        None => vec![full],
    }
}

/// Résolution POSIX : le premier de `LC_ALL`, `LC_MESSAGES`, `LANG` qui est défini et non vide fait foi (un `LC_ALL=en_US`
/// l'emporte donc sur `LANG=fr_FR`). `LANGUAGE` (liste séparée par « : », propre à gettext) passe avant, sauf locale `C`.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn lang_from_posix_env(var: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let get = |name: &str| var(name).filter(|v| !v.trim().is_empty());
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|name| get(name));
    if locale.as_deref().is_some_and(|l| matches!(l.trim(), "C" | "POSIX")) {
        return Vec::new();
    }
    let list = get("LANGUAGE").unwrap_or_default();
    list.split(':').chain(locale.as_deref()).flat_map(locale_tag_candidates).collect()
}

/// Extrait la valeur de `reg query … /v LocaleName` (`    LocaleName    REG_SZ    fr-FR`).
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn locale_from_reg_output(output: &str) -> Option<String> {
    output.lines().find(|l| l.contains("LocaleName") && l.contains("REG_SZ")).and_then(|l| l.split_whitespace().last()).map(str::to_owned)
}

impl DockPosition {
    pub const ALL: [Self; 4] = [Self::Top, Self::Bottom, Self::Left, Self::Right];
    pub const fn is_horizontal(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }
    pub fn label(self, lang: &Option<String>) -> &'static str {
        let s = crate::i18n::strings(lang);
        match self {
            Self::Top => s.pos_top,
            Self::Bottom => s.pos_bottom,
            Self::Left => s.pos_left,
            Self::Right => s.pos_right,
        }
    }
}

impl HideMode {
    pub fn label(self, lang: &Option<String>) -> &'static str {
        let s = crate::i18n::strings(lang);
        match self {
            Self::AlwaysVisible => s.hide_always,
            Self::AutoHide => s.hide_auto,
            Self::IntelligentDodge => s.hide_intelligent,
        }
    }
}

impl ThemeMode {
    pub fn label(self, lang: &Option<String>) -> &'static str {
        let s = crate::i18n::strings(lang);
        match self {
            Self::Auto => s.theme_auto,
            Self::Light => s.theme_light,
            Self::Dark => s.theme_dark,
        }
    }
}

impl StackDisplay {
    pub fn label(self, lang: &Option<String>) -> &'static str {
        let s = crate::i18n::strings(lang);
        match self {
            Self::Fan => s.stack_fan,
            Self::Grid => s.stack_grid,
            Self::List => s.stack_list,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    #[serde(alias = "system")]
    Auto,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActiveClickAction {
    /// Comportement macOS classique : ne fait rien (ou fait tourner les fenêtres).
    #[default]
    None,
    /// Réduit la fenêtre active si elle est déjà au premier plan.
    MinimizeActive,
    /// Réduit toutes les fenêtres visibles de l'application.
    MinimizeAll,
}

impl ActiveClickAction {
    pub fn label(self, lang: &Option<String>) -> &'static str {
        let s = crate::i18n::strings(lang);
        match self {
            Self::None => s.click_none,
            Self::MinimizeActive => s.click_minimize_active,
            Self::MinimizeAll => s.click_minimize_all,
        }
    }
}

/// Mode de prévisualisation au survol d'une icône d'application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HoverPreviewMode {
    /// Comportement macOS d'origine : simple étiquette du nom de l'application.
    #[default]
    Off,
    /// Liste interactive des fenêtres ouvertes (clic pour activer, × pour fermer).
    List,
    /// Miniatures visuelles des fenêtres ouvertes.
    Thumbnails,
}

impl HoverPreviewMode {
    /// Sans positionnement (Wayland), pas de miniatures : repli sur `List`.
    pub fn effective(self, positioning: bool) -> Self {
        match self {
            Self::Thumbnails if !positioning => Self::List,
            mode => mode,
        }
    }
}

// Désérialisation tolérante : accepte `true`/`false` (ancien format booléen) en plus des
// variantes textuelles (`off`, `list`, `thumbnails`).
impl<'de> Deserialize<'de> for HoverPreviewMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Bool(bool),
            Str(String),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Bool(false) => Ok(Self::Off),
            Raw::Bool(true) => Ok(Self::List),
            Raw::Str(s) => match s.as_str() {
                "off" | "none" | "false" => Ok(Self::Off),
                "list" | "true" => Ok(Self::List),
                "thumbnails" | "thumbs" => Ok(Self::Thumbnails),
                _ => Ok(Self::Off),
            },
        }
    }
}

impl HoverPreviewMode {
    pub fn label(self, lang: &Option<String>) -> &'static str {
        let s = crate::i18n::strings(lang);
        match self {
            Self::Off => s.preview_off,
            Self::List => s.preview_list,
            Self::Thumbnails => s.preview_thumbnails,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HideMode {
    /// Le Dock réserve son espace (struts) et reste affiché.
    #[default]
    AlwaysVisible,
    /// Masqué dès que le curseur le quitte ; réapparaît au contact du bord de l'écran.
    AutoHide,
    /// Masqué seulement quand la fenêtre active le chevauche.
    IntelligentDodge,
}

impl HideMode {
    /// Sans positionnement (Wayland), le chevauchement est indétectable : repli sur `AutoHide`.
    /// La valeur enregistrée reste intacte (config.toml est partagé avec les sessions X11).
    pub fn effective(self, positioning: bool) -> Self {
        match self {
            Self::IntelligentDodge if !positioning => Self::AutoHide,
            mode => mode,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StackDisplay {
    #[default]
    Fan,
    Grid,
    List,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RenderBackend {
    /// Plus lourd en mémoire (compter plusieurs fois celle de `Glow` sous Windows) mais indépendant du pilote
    /// OpenGL : c'est le repli quand `Glow` ne démarre pas.
    Wgpu,
    /// Léger : c'est le moteur par défaut d'un Dock qui se veut économe.
    #[default]
    Glow,
}

impl RenderBackend {
    /// Nom tel qu'écrit dans `config.toml` et accepté par `--renderer`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Wgpu => "wgpu",
            Self::Glow => "glow",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "wgpu" => Some(Self::Wgpu),
            "glow" => Some(Self::Glow),
            _ => None,
        }
    }
}

// ───────────────────────────── plages valides ─────────────────────────────

pub const ICON_SIZE_RANGE: RangeInclusive<f32> = 24.0..=96.0;
pub const MAGNIFICATION_RANGE: RangeInclusive<f32> = 1.0..=2.5;
pub const OPACITY_RANGE: RangeInclusive<f32> = 0.2..=1.0;
pub const REVEAL_DELAY_RANGE: RangeInclusive<u64> = 0..=2000;
/// Nombre maximal d'applications récentes (non épinglées) en zone 2.
pub const MAX_RECENT_APPS: usize = 3;

fn clamp_f32(v: f32, range: &RangeInclusive<f32>, default: f32) -> f32 {
    if v.is_finite() { v.clamp(*range.start(), *range.end()) } else { default }
}

// ───────────────────────────── sections ─────────────────────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DockConfig {
    // ── Apparence ──
    /// Taille de base d'une icône, en points logiques (24 – 96).
    pub icon_size: f32,
    pub magnification_enabled: bool,
    /// Facteur d'agrandissement maximal (1,0 – 2,5).
    pub magnification_scale: f32,
    pub theme: ThemeMode,
    /// Opacité du socle « verre » (0,2 – 1,0).
    pub opacity: f32,
    pub show_active_dots: bool,
    pub show_badges: bool,

    // ── Position & comportement ──
    pub position: DockPosition,
    /// Indice dans la liste des moniteurs, l'écran principal d'abord (0 = principal).
    pub monitor_index: usize,
    pub hide_mode: HideMode,
    /// Délai de réapparition au contact du bord de l'écran.
    pub reveal_delay_ms: u64,

    // ── Langue ──
    /// Code d'une langue installée (`fr`, `en`, `de`…) ; `None` : celle du système. `"auto"` (anciens fichiers) vaut `None`.
    #[serde(deserialize_with = "deserialize_language", skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,

    // ── Fenêtres & zones ──
    pub active_click_action: ActiveClickAction,

    /// Zone 2 : jusqu'à [`MAX_RECENT_APPS`] applications actives non épinglées.
    pub show_recent_apps: bool,
    /// `true` : pas de miniature de fenêtre réduite en zone 3 (la fenêtre reste sur l'icône de son appli).
    pub minimize_to_app_icon: bool,
    /// Mode de prévisualisation des fenêtres au survol d'une icône d'application.
    pub hover_window_preview: HoverPreviewMode,
    /// `true` : séparateurs entre les trois zones (apps | récentes | contenus). `false` : les récentes
    /// se fondent avec les épinglées ; seul le séparateur avant piles et corbeille subsiste.
    pub strict_zones: bool,

    // ── Réglages fins (fichier uniquement) ──
    pub spacing: f32,
    pub margin: f32,
    pub padding: f32,
    pub corner_radius: f32,
    /// Largeur de la gaussienne de magnification, en « pas d'icône ».
    pub magnification_sigma: f32,
    pub show_labels: bool,
    /// Commande du bouton « Applications » ; vide = lanceur intégré.
    pub launcher_command: String,
}

impl Default for DockConfig {
    fn default() -> Self {
        Self {
            icon_size: 48.0,
            magnification_enabled: true,
            magnification_scale: 1.6,
            theme: ThemeMode::Auto,
            opacity: 0.85,
            show_active_dots: true,
            show_badges: true,
            active_click_action: ActiveClickAction::None,
            position: DockPosition::Bottom,
            monitor_index: 0,
            hide_mode: HideMode::AlwaysVisible,
            reveal_delay_ms: 150,
            show_recent_apps: true,
            minimize_to_app_icon: false,
            hover_window_preview: HoverPreviewMode::Off,
            strict_zones: true,
            spacing: 6.0,
            margin: 6.0,
            padding: 8.0,
            corner_radius: 18.0,
            magnification_sigma: 1.5,
            show_labels: true,
            launcher_command: String::new(),
            language: None,
        }
    }
}

/// `"auto"`, vide ou invalide → `None` ; sinon le code normalisé (`FR` → `fr`, `pt_BR` → `pt-br`).
fn deserialize_language<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.as_deref().and_then(crate::i18n::normalize_code))
}

impl DockConfig {
    /// Ramène toute valeur hors plage (ou non finie) dans sa plage plutôt que de refuser le fichier.
    pub fn sanitize(&mut self) {
        let d = Self::default();
        self.icon_size = clamp_f32(self.icon_size, &ICON_SIZE_RANGE, d.icon_size);
        self.magnification_scale = clamp_f32(self.magnification_scale, &MAGNIFICATION_RANGE, d.magnification_scale);
        self.opacity = clamp_f32(self.opacity, &OPACITY_RANGE, d.opacity);
        self.reveal_delay_ms = self.reveal_delay_ms.clamp(*REVEAL_DELAY_RANGE.start(), *REVEAL_DELAY_RANGE.end());
        self.spacing = clamp_f32(self.spacing, &(0.0..=40.0), d.spacing);
        self.margin = clamp_f32(self.margin, &(0.0..=80.0), d.margin);
        self.padding = clamp_f32(self.padding, &(0.0..=40.0), d.padding);
        self.corner_radius = clamp_f32(self.corner_radius, &(0.0..=60.0), d.corner_radius);
        self.magnification_sigma = clamp_f32(self.magnification_sigma, &(0.5..=6.0), d.magnification_sigma);
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderConfig {
    /// Moteur de rendu ; pris en compte au prochain démarrage.
    pub backend: RenderBackend,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StackConfig {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default)]
    pub display: StackDisplay,
}

/// Fichier complet. L'ordre des champs compte pour TOML : valeurs simples, puis tables, puis tableaux de tables.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Identifiants d'applications épinglées, dans l'ordre d'affichage (cf. `normalize_app_id` : `firefox.desktop`
    /// sous Linux, `Firefox.lnk` sous Windows).
    pub pinned: Vec<AppId>,
    pub render: RenderConfig,
    pub dock: DockConfig,
    pub stacks: Vec<StackConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            // Valeurs de repli (fichier présent mais sans `pinned`) : au premier lancement, le binaire choisit les
            // applications par défaut du système (`first_run`). Les entrées absentes sont ignorées à l'affichage.
            pinned: ["nemo.desktop", "firefox.desktop", "org.gnome.Terminal.desktop"].map(String::from).to_vec(),
            render: RenderConfig::default(),
            dock: DockConfig::default(),
            // `$DOWNLOADS` : le vrai dossier de la machine (`~/Téléchargements` en français, `Downloads` ailleurs), ou le
            // dossier personnel à défaut ; la configuration reste partageable entre Linux et Windows.
            stacks: vec![StackConfig { path: "$DOWNLOADS".into(), label: None, display: StackDisplay::Fan }],
        }
    }
}

impl Config {
    pub fn default_path() -> PathBuf {
        dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("dockcraft").join("config.toml")
    }

    /// Analyse un texte TOML et borne les valeurs.
    pub fn parse(text: &str) -> Result<Self, toml::de::Error> {
        let mut cfg: Config = toml::from_str(text)?;
        cfg.sanitize();
        Ok(cfg)
    }

    /// Charge le fichier ; absent → valeurs par défaut.
    pub fn load_or_default(path: &Path) -> Result<Self, ConfigError> {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).map_err(|source| ConfigError::Parse { path: path.into(), source }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(ConfigError::Io { path: path.into(), source }),
        }
    }

    pub fn sanitize(&mut self) {
        self.dock.sanitize();
    }

    /// Réglages d'apparence/comportement par défaut, en conservant les apps épinglées et les piles.
    pub fn reset_settings(&mut self) {
        let keep = (std::mem::take(&mut self.pinned), std::mem::take(&mut self.stacks));
        *self = Self::default();
        (self.pinned, self.stacks) = keep;
    }

    pub fn to_toml(&self) -> Result<String, ConfigError> {
        Ok(toml::to_string_pretty(self)?)
    }

    /// Écriture atomique : fichier temporaire voisin, `fsync`, puis `rename`.
    pub fn save_atomic(&self, path: &Path) -> Result<(), ConfigError> {
        use io::Write;
        let io_err = |source| ConfigError::Io { path: path.into(), source };
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            fs::create_dir_all(dir).map_err(io_err)?;
        }
        let tmp = path.with_extension(format!("toml.tmp{}", std::process::id()));
        let text = self.to_toml()?;
        let write = || -> io::Result<()> {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
            fs::rename(&tmp, path)
        };
        write().map_err(|e| {
            let _ = fs::remove_file(&tmp);
            io_err(e)
        })
    }
}

/// Variables de dossiers connus du système, utilisables dans un chemin de la configuration (`$DOWNLOADS`…).
const FOLDER_TOKENS: [&str; 3] = ["DOWNLOADS", "DOCUMENTS", "DESKTOP"];

/// Développe un chemin de la configuration : `~` (dossier personnel) ou `$DOWNLOADS`, `$DOCUMENTS`, `$DESKTOP`
/// (dossiers connus du système : portables d'une langue ou d'un système à l'autre), éventuellement suivis d'un
/// sous-chemin (`~/mon_dossier`, `~\mon_dossier`, `$DOCUMENTS/Projets`). Un dossier connu absent de cette machine
/// donne le dossier personnel ; tout autre chemin est gardé tel quel.
pub fn expand_tilde(path: &str) -> PathBuf {
    let home = dirs::home_dir().unwrap_or_default();
    expand_with(path, &home, |name| match name {
        "DOWNLOADS" => dirs::download_dir(),
        "DOCUMENTS" => dirs::document_dir(),
        "DESKTOP" => dirs::desktop_dir(),
        _ => None,
    })
}

/// `expand_tilde` avec le dossier personnel et la recherche des dossiers connus fournis (testable sans le système).
fn expand_with(path: &str, home: &Path, known_dir: impl Fn(&str) -> Option<PathBuf>) -> PathBuf {
    let is_separator = |c: char| c == '/' || c == '\\';
    let (base, rest) = if let Some(rest) = path.strip_prefix('~') {
        (home.to_path_buf(), rest)
    } else if let Some(after) = path.strip_prefix('$') {
        let end = after.find(is_separator).unwrap_or(after.len());
        let (name, rest) = after.split_at(end);
        let name = name.to_ascii_uppercase();
        if !FOLDER_TOKENS.contains(&name.as_str()) {
            return PathBuf::from(path);
        }
        (known_dir(&name).filter(|dir| dir.is_dir()).unwrap_or_else(|| home.to_path_buf()), rest)
    } else {
        return PathBuf::from(path);
    };
    if !rest.is_empty() && !rest.starts_with(is_separator) {
        return PathBuf::from(path); // `~user/x`, `$DOWNLOADSX` : pas une variable
    }
    let tail = rest.trim_start_matches(is_separator).replace('\\', "/");
    if tail.is_empty() { base } else { base.join(tail) }
}

// ───────────────────────────── synchronisation ─────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub enum ConfigEvent {
    /// Le fichier a été modifié ailleurs (éditeur, script, agent) : nouvelle configuration valide.
    Reloaded(Config),
    /// Le fichier est invalide : la configuration courante est conservée.
    Invalid(String),
    /// L'écriture automatique a échoué.
    SaveFailed(String),
}

pub type Wake = Arc<dyn Fn() + Send + Sync>;

enum SaveMsg {
    Save(Config),
    Flush(mpsc::Sender<()>),
}

pub struct ConfigStore {
    path: PathBuf,
    save_tx: Option<mpsc::Sender<SaveMsg>>,
    saver: Option<thread::JoinHandle<()>>,
    /// Le `Drop` du watcher arrête le thread de surveillance.
    _watcher: notify::RecommendedWatcher,
}

impl ConfigStore {
    pub const SAVE_DEBOUNCE: Duration = Duration::from_millis(200);
    pub const WATCH_DEBOUNCE: Duration = Duration::from_millis(150);

    /// Démarre la surveillance et le thread de sauvegarde. `initial` est la configuration déjà en
    /// mémoire (sert à ignorer l'écho de nos propres écritures) ; `wake` réveille la boucle UI.
    pub fn start(path: PathBuf, initial: Config, events: mpsc::Sender<ConfigEvent>, wake: Wake) -> Result<Self, ConfigError> {
        let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
        fs::create_dir_all(&dir).map_err(|source| ConfigError::Io { path: dir.clone(), source })?;
        let known = Arc::new(Mutex::new(initial));

        // ── Surveillance du dossier ──
        let (ping_tx, ping_rx) = mpsc::channel::<()>();
        let watcher = Self::watch_dir(&dir, &path, ping_tx)?;
        Self::spawn_reload_thread(path.clone(), Arc::clone(&known), ping_rx, events.clone(), Arc::clone(&wake))?;

        // ── Sauvegarde différée ──
        let (save_tx, save_rx) = mpsc::channel::<SaveMsg>();
        let saver = Self::spawn_save_thread(path.clone(), known, save_rx, events, wake)?;

        Ok(Self { path, save_tx: Some(save_tx), saver: Some(saver), _watcher: watcher })
    }

    /// Surveille `dir` et signale sur `ping` tout événement (hors simple accès) touchant le fichier de `path`.
    fn watch_dir(dir: &Path, path: &Path, ping: mpsc::Sender<()>) -> Result<notify::RecommendedWatcher, ConfigError> {
        let file_name = path.file_name().map(ToOwned::to_owned);
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res {
                let ours = ev.paths.iter().any(|p| p.file_name() == file_name.as_deref());
                if ours && !matches!(ev.kind, EventKind::Access(_)) {
                    let _ = ping.send(());
                }
            }
        })
        .map_err(|e| ConfigError::Watch(e.to_string()))?;
        watcher.watch(dir, RecursiveMode::NonRecursive).map_err(|e| ConfigError::Watch(e.to_string()))?;
        Ok(watcher)
    }

    fn spawn_reload_thread(path: PathBuf, known: Arc<Mutex<Config>>, ping_rx: mpsc::Receiver<()>, events: mpsc::Sender<ConfigEvent>, wake: Wake) -> Result<(), ConfigError> {
        thread::Builder::new().name("dockcraft-config-watch".into()).spawn(move || Self::reload_loop(&path, &known, &ping_rx, &events, &wake)).map_err(|e| ConfigError::Watch(e.to_string()))?;
        Ok(())
    }

    fn reload_loop(path: &Path, known: &Mutex<Config>, ping_rx: &mpsc::Receiver<()>, events: &mpsc::Sender<ConfigEvent>, wake: &Wake) {
        let mut last_error: Option<String> = None;
        while ping_rx.recv().is_ok() {
            while ping_rx.recv_timeout(Self::WATCH_DEBOUNCE).is_ok() {} // rafale d'événements → un seul rechargement
            let outcome = match fs::read_to_string(path) {
                Ok(text) => Config::parse(&text).map_err(|e| e.to_string()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue, // fichier supprimé : on garde la config
                Err(e) => Err(e.to_string()),
            };
            let Some(event) = Self::reload_event(outcome, known, &mut last_error) else { continue };
            if events.send(event).is_err() {
                return;
            }
            wake();
        }
    }

    /// `None` s'il n'y a rien à signaler : configuration inchangée, ou erreur déjà rapportée.
    fn reload_event(outcome: Result<Config, String>, known: &Mutex<Config>, last_error: &mut Option<String>) -> Option<ConfigEvent> {
        match outcome {
            Ok(cfg) => {
                *last_error = None;
                let mut k = known.lock().unwrap_or_else(|e| e.into_inner());
                if *k == cfg {
                    return None; // écho de notre propre écriture, ou modification sans effet
                }
                *k = cfg.clone();
                Some(ConfigEvent::Reloaded(cfg))
            }
            Err(msg) if last_error.as_ref() == Some(&msg) => None,
            Err(msg) => {
                *last_error = Some(msg.clone());
                Some(ConfigEvent::Invalid(msg))
            }
        }
    }

    fn spawn_save_thread(path: PathBuf, known: Arc<Mutex<Config>>, save_rx: mpsc::Receiver<SaveMsg>, events: mpsc::Sender<ConfigEvent>, wake: Wake) -> Result<thread::JoinHandle<()>, ConfigError> {
        thread::Builder::new()
            .name("dockcraft-config-save".into())
            .spawn(move || {
                let write = |cfg: Config| {
                    // `known` est mis à jour *avant* l'écriture : l'événement du watcher qui suit sera reconnu comme un écho.
                    *known.lock().unwrap_or_else(|e| e.into_inner()) = cfg.clone();
                    if let Err(e) = cfg.save_atomic(&path) {
                        let _ = events.send(ConfigEvent::SaveFailed(e.to_string()));
                        wake();
                    }
                };
                Self::save_loop(&save_rx, write);
            })
            .map_err(|e| ConfigError::Watch(e.to_string()))
    }

    fn save_loop(save_rx: &mpsc::Receiver<SaveMsg>, write: impl Fn(Config)) {
        while let Ok(first) = save_rx.recv() {
            let (mut pending, mut acks) = (None, Vec::new());
            match first {
                SaveMsg::Save(c) => pending = Some(c),
                SaveMsg::Flush(ack) => acks.push(ack),
            }
            // Debounce « trailing » : on écrit 200 ms après le *dernier* changement.
            while acks.is_empty() {
                match save_rx.recv_timeout(Self::SAVE_DEBOUNCE) {
                    Ok(SaveMsg::Save(c)) => pending = Some(c),
                    Ok(SaveMsg::Flush(ack)) => acks.push(ack),
                    Err(mpsc::RecvTimeoutError::Timeout) => break,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        pending.take().map(&write);
                        return;
                    }
                }
            }
            pending.take().map(&write);
            for ack in acks {
                let _ = ack.send(());
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Planifie l'écriture (la dernière demande dans les 200 ms l'emporte).
    pub fn save_debounced(&self, cfg: Config) {
        if let Some(tx) = &self.save_tx {
            let _ = tx.send(SaveMsg::Save(cfg));
        }
    }

    /// Écrit immédiatement ce qui est en attente (à l'arrêt du Dock).
    pub fn flush(&self) {
        if let Some(tx) = &self.save_tx {
            let (ack_tx, ack_rx) = mpsc::channel();
            if tx.send(SaveMsg::Flush(ack_tx)).is_ok() {
                let _ = ack_rx.recv_timeout(Duration::from_secs(2));
            }
        }
    }
}

impl Drop for ConfigStore {
    fn drop(&mut self) {
        self.flush();
        drop(self.save_tx.take());
        if let Some(h) = self.saver.take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn tmp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dockcraft-cfg-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn start(dir: &Path, initial: Config) -> (ConfigStore, mpsc::Receiver<ConfigEvent>) {
        let (tx, rx) = mpsc::channel();
        let store = ConfigStore::start(dir.join("config.toml"), initial, tx, Arc::new(|| {})).unwrap();
        thread::sleep(Duration::from_millis(100)); // laisse inotify s'armer
        (store, rx)
    }

    #[test]
    fn locale_tags_give_the_regional_code_then_the_language() {
        for (tag, expected) in [("fr", vec!["fr"]), ("fr_FR.UTF-8", vec!["fr-fr", "fr"]), ("fr@euro", vec!["fr"]), ("pt-BR", vec!["pt-br", "pt"]), ("fur_IT", vec!["fur-it", "fur"])] {
            assert_eq!(locale_tag_candidates(tag), expected, "{tag}");
        }
        for none in ["C", "C.UTF-8", "POSIX", ""] {
            assert!(locale_tag_candidates(none).is_empty(), "{none}");
        }
    }

    #[test]
    fn posix_precedence_is_lc_all_then_lc_messages_then_lang() {
        let env = |pairs: &'static [(&'static str, &'static str)]| move |name: &str| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| (*v).to_owned());
        // Régression : LC_ALL=en_US doit l'emporter sur LANG=fr_FR.
        assert_eq!(lang_from_posix_env(env(&[("LC_ALL", "en_US.UTF-8"), ("LANG", "fr_FR.UTF-8")])), ["en-us", "en"]);
        assert_eq!(lang_from_posix_env(env(&[("LANG", "fr_FR.UTF-8")])), ["fr-fr", "fr"]);
        assert_eq!(lang_from_posix_env(env(&[("LC_ALL", ""), ("LANG", "fr_FR.UTF-8")])), ["fr-fr", "fr"], "variable vide = non définie");
        assert_eq!(lang_from_posix_env(env(&[("LC_MESSAGES", "fr_FR"), ("LANG", "en_US")])), ["fr-fr", "fr"]);
        assert!(lang_from_posix_env(env(&[])).is_empty());
        // GNU : LANGUAGE (liste) passe avant la locale, sauf en locale C.
        assert_eq!(lang_from_posix_env(env(&[("LANGUAGE", "de:fr"), ("LANG", "en_US.UTF-8")])), ["de", "fr", "en-us", "en"]);
        assert!(lang_from_posix_env(env(&[("LANGUAGE", "fr"), ("LC_ALL", "C")])).is_empty());
    }

    #[test]
    fn legacy_language_values_still_load() {
        let language = |v: &str| Config::parse(&format!("[dock]\nlanguage = \"{v}\"\n")).unwrap().dock.language;
        assert_eq!(language("auto"), None);
        assert_eq!(language("fr").as_deref(), Some("fr"));
        assert_eq!(language("en").as_deref(), Some("en"));
        assert_eq!(language("pt_BR").as_deref(), Some("pt-br"));
        assert_eq!(Config::parse("").unwrap().dock.language, None);
        assert!(!Config::default().to_toml().unwrap().contains("language"), "« Automatique » n'est pas écrit");
    }

    #[test]
    fn the_windows_locale_is_read_from_reg_output() {
        let out = "\r\nHKEY_CURRENT_USER\\Control Panel\\International\r\n    LocaleName    REG_SZ    fr-FR\r\n\r\n";
        assert_eq!(locale_from_reg_output(out).as_deref(), Some("fr-FR"));
        assert_eq!(locale_from_reg_output("ERREUR : valeur introuvable"), None);
    }

    #[test]
    fn the_example_file_documents_the_real_defaults() {
        // `config/config.example.toml` annonce « valeurs par défaut ci-dessous » : il ne doit pas dériver du code.
        let example = Config::parse(include_str!("../../../config/config.example.toml")).expect("l'exemple doit rester valide");
        let d = Config::default();
        assert_eq!(example.dock, d.dock, "section [dock] de l'exemple ≠ valeurs par défaut");
        assert_eq!(example.render, d.render, "section [render] de l'exemple ≠ valeurs par défaut");
        assert_eq!(example.stacks, d.stacks, "pile d'exemple ≠ pile par défaut");
    }

    #[test]
    fn defaults_match_the_specification() {
        let d = DockConfig::default();
        assert_eq!((d.icon_size, d.magnification_enabled, d.magnification_scale, d.theme, d.opacity), (48.0, true, 1.6, ThemeMode::Auto, 0.85));
        assert_eq!((d.show_active_dots, d.show_badges, d.position, d.monitor_index, d.hide_mode, d.reveal_delay_ms), (true, true, DockPosition::Bottom, 0, HideMode::AlwaysVisible, 150));
        assert_eq!((d.show_recent_apps, d.minimize_to_app_icon, d.hover_window_preview, d.strict_zones), (true, false, HoverPreviewMode::Off, true));
    }

    #[test]
    fn glow_is_the_default_renderer_and_names_roundtrip() {
        assert_eq!(Config::default().render.backend, RenderBackend::Glow);
        for backend in [RenderBackend::Glow, RenderBackend::Wgpu] {
            assert_eq!(RenderBackend::from_name(backend.name()), Some(backend));
            let toml = format!("[render]\nbackend = \"{}\"\n", backend.name());
            assert_eq!(Config::parse(&toml).unwrap().render.backend, backend, "le nom écrit dans le fichier est celui de `name()`");
        }
        assert_eq!(RenderBackend::from_name(" WGPU "), Some(RenderBackend::Wgpu));
        assert_eq!(RenderBackend::from_name("vulkan"), None);
    }

    #[test]
    fn tilde_and_folder_tokens_are_expanded() {
        let home = Path::new("/home/p-g");
        let tmp = std::env::temp_dir(); // existe : sert de dossier « Téléchargements »
        let known = |name: &str| (name == "DOWNLOADS").then(|| tmp.clone());
        assert_eq!(expand_with("~", home, known), home);
        assert_eq!(expand_with("~/a/b", home, known), home.join("a/b"));
        assert_eq!(expand_with(r"~\a\b", home, known), home.join("a/b"), "séparateur Windows accepté");
        assert_eq!(expand_with("~user/x", home, known), PathBuf::from("~user/x"), "pas le dossier personnel");
        assert_eq!(expand_with("$DOWNLOADS", home, known), tmp);
        assert_eq!(expand_with("$downloads/sub", home, known), tmp.join("sub"), "nom insensible à la casse");
        assert_eq!(expand_with("$DOCUMENTS", home, known), home, "dossier connu absent de la machine : le dossier personnel");
        assert_eq!(expand_with("$DOWNLOADSX", home, known), PathBuf::from("$DOWNLOADSX"), "variable inconnue : laissée telle quelle");
        assert_eq!(expand_with("/mnt/data", home, known), PathBuf::from("/mnt/data"));
    }

    #[test]
    fn default_stack_points_to_an_existing_folder() {
        if dirs::home_dir().is_none() {
            return; // environnement sans dossier personnel (intégration continue) : rien à vérifier
        }
        let stack = &Config::default().stacks[0];
        assert!(expand_tilde(&stack.path).is_dir(), "« {} » doit exister, sinon la pile est vide", stack.path);
    }

    #[test]
    fn default_roundtrips_through_toml() {
        let cfg = Config::default();
        let back: Config = toml::from_str(&cfg.to_toml().unwrap()).unwrap();
        assert_eq!(cfg, back);
    }

    #[test]
    fn enums_use_readable_toml_names() {
        let mut c = Config::default();
        c.dock.hide_mode = HideMode::IntelligentDodge;
        c.dock.position = DockPosition::Right;
        c.dock.hover_window_preview = HoverPreviewMode::Thumbnails;
        let text = c.to_toml().unwrap();
        assert!(
            text.contains("hide_mode = \"intelligent_dodge\"") && text.contains("position = \"right\"") && text.contains("theme = \"auto\"") && text.contains("hover_window_preview = \"thumbnails\""),
            "{text}"
        );
    }

    #[test]
    fn hover_preview_accepts_legacy_bool() {
        let c = Config::parse("[dock]\nhover_window_preview = true\n").unwrap();
        assert_eq!(c.dock.hover_window_preview, HoverPreviewMode::List);
        let c = Config::parse("[dock]\nhover_window_preview = false\n").unwrap();
        assert_eq!(c.dock.hover_window_preview, HoverPreviewMode::Off);
        let c = Config::parse("[dock]\nhover_window_preview = \"thumbnails\"\n").unwrap();
        assert_eq!(c.dock.hover_window_preview, HoverPreviewMode::Thumbnails);
    }

    #[test]
    fn out_of_range_and_non_finite_values_are_clamped() {
        let c = Config::parse("[dock]\nicon_size = 500.0\nmagnification_scale = 0.1\nopacity = nan\nreveal_delay_ms = 99999\n").unwrap();
        assert_eq!((c.dock.icon_size, c.dock.magnification_scale, c.dock.opacity, c.dock.reveal_delay_ms), (96.0, 1.0, 0.85, 2000));
    }

    #[test]
    fn files_from_the_previous_version_still_load() {
        let old = "pinned = [\"firefox.desktop\"]\n[dock]\nposition = \"left\"\nicon_size = 40.0\nautohide = true\n[magnification]\nfactor = 2.0\n[appearance]\ntheme = \"system\"\n";
        let c = Config::parse(old).unwrap();
        assert_eq!((c.dock.position, c.dock.icon_size, c.pinned.len()), (DockPosition::Left, 40.0, 1));
        assert_eq!(c.dock.hide_mode, HideMode::AlwaysVisible);
    }

    #[test]
    fn reset_keeps_pins_and_stacks() {
        let mut c = Config { pinned: vec!["a.desktop".into()], dock: DockConfig { icon_size: 90.0, ..DockConfig::default() }, ..Config::default() };
        c.reset_settings();
        assert_eq!((c.pinned.clone(), c.dock.icon_size), (vec!["a.desktop".to_string()], 48.0));
    }

    #[test]
    fn atomic_save_leaves_no_temporary_file() {
        let dir = tmp_dir("atomic");
        let path = dir.join("sub").join("config.toml");
        Config::default().save_atomic(&path).unwrap();
        assert_eq!(Config::load_or_default(&path).unwrap(), Config::default());
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(leftovers.len(), 1, "{leftovers:?}");
    }

    #[test]
    fn external_edit_is_reloaded_without_restart() {
        let dir = tmp_dir("external");
        let (_store, rx) = start(&dir, Config::default());
        fs::write(dir.join("config.toml"), "[dock]\nicon_size = 72.0\nposition = \"left\"\n").unwrap();
        match rx.recv_timeout(Duration::from_secs(3)).expect("rechargement attendu") {
            ConfigEvent::Reloaded(c) => assert_eq!((c.dock.icon_size, c.dock.position), (72.0, DockPosition::Left)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn invalid_file_is_reported_once_and_does_not_replace_the_config() {
        let dir = tmp_dir("invalid");
        let (_store, rx) = start(&dir, Config::default());
        fs::write(dir.join("config.toml"), "[dock\nicon_size = ").unwrap();
        assert!(matches!(rx.recv_timeout(Duration::from_secs(3)), Ok(ConfigEvent::Invalid(_))));
        fs::write(dir.join("config.toml"), "[dock\nicon_size = ").unwrap(); // même erreur : pas de répétition
        assert!(rx.recv_timeout(Duration::from_millis(600)).is_err());
        fs::write(dir.join("config.toml"), "[dock]\nicon_size = 30.0\n").unwrap();
        assert!(matches!(rx.recv_timeout(Duration::from_secs(3)), Ok(ConfigEvent::Reloaded(c)) if c.dock.icon_size == 30.0));
    }

    #[test]
    fn saves_are_debounced_atomic_and_not_echoed_back() {
        let dir = tmp_dir("save");
        let path = dir.join("config.toml");
        let (store, rx) = start(&dir, Config::default());
        let start_t = Instant::now();
        for size in [30.0, 40.0, 50.0, 60.0, 70.0] {
            let mut c = Config::default();
            c.dock.icon_size = size;
            store.save_debounced(c);
            thread::sleep(Duration::from_millis(30));
        }
        assert!(!path.exists(), "rien n'est écrit pendant la rafale (debounce)");
        let deadline = Instant::now() + Duration::from_secs(3);
        while !path.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(start_t.elapsed() >= Duration::from_millis(300), "écriture au plus tôt 200 ms après le dernier changement");
        assert_eq!(Config::load_or_default(&path).unwrap().dock.icon_size, 70.0, "seule la dernière valeur est écrite");
        assert!(rx.recv_timeout(Duration::from_millis(700)).is_err(), "pas d'écho de notre propre écriture");
    }

    #[test]
    fn flush_writes_pending_changes_immediately() {
        let dir = tmp_dir("flush");
        let (store, _rx) = start(&dir, Config::default());
        let mut c = Config::default();
        c.dock.opacity = 0.5;
        store.save_debounced(c);
        store.flush();
        assert_eq!(Config::load_or_default(&dir.join("config.toml")).unwrap().dock.opacity, 0.5);
    }
}
