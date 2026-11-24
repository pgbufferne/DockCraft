//! Configuration locale `~/.config/dockcraft/config.toml`.
//!
//! Chaque section a `#[serde(default)]` : un fichier partiel (ou absent) est valide.
//! Les champs « valeurs simples » (`pinned`) sont placés avant les tables pour
//! garantir une sérialisation TOML valide.

use std::{fs, io, path::{Path, PathBuf}};

use serde::{Deserialize, Serialize};

use crate::model::AppId;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("accès à {path}: {source}")]
    Io { path: PathBuf, #[source] source: io::Error },
    #[error("TOML invalide dans {path}: {source}")]
    Parse { path: PathBuf, #[source] source: toml::de::Error },
    #[error("sérialisation TOML: {0}")]
    Serialize(#[from] toml::ser::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockPosition {
    #[default]
    Bottom,
    Left,
    Right,
}

impl DockPosition {
    pub const fn is_horizontal(self) -> bool {
        matches!(self, Self::Bottom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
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
pub enum RunningMode {
    /// Les `recent_count` dernières applications actives non épinglées.
    #[default]
    Recent,
    /// Toutes les applications actives non épinglées.
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RenderBackend {
    #[default]
    Wgpu,
    Glow,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DockConfig {
    pub position: DockPosition,
    /// Taille de base d'une icône, en points logiques.
    pub icon_size: f32,
    /// Espace entre deux icônes (points).
    pub spacing: f32,
    /// Distance entre le bord de l'écran et le Dock (points).
    pub margin: f32,
    /// Marge interne du « socle » (points).
    pub padding: f32,
    pub autohide: bool,
    /// Moniteur du Dock : nom RandR (ex. `HDMI-1`), indice (`0`, `1`…), ou vide = moniteur principal.
    pub monitor: String,
    /// Commande lancée par le bouton « lanceur » (vide = aucune action).
    pub launcher_command: String,
}

impl Default for DockConfig {
    fn default() -> Self {
        Self { position: DockPosition::Bottom, icon_size: 48.0, spacing: 6.0, margin: 6.0, padding: 8.0, autohide: false, monitor: String::new(), launcher_command: String::new() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MagnificationConfig {
    pub enabled: bool,
    /// Facteur d'agrandissement maximal (1.0 = aucun).
    pub factor: f32,
    /// Écart-type de la gaussienne, exprimé en « pas d'icône » (taille + espacement).
    pub sigma_icons: f32,
}

impl Default for MagnificationConfig {
    fn default() -> Self {
        Self { enabled: true, factor: 1.9, sigma_icons: 1.5 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunningConfig {
    pub mode: RunningMode,
    pub recent_count: usize,
}

impl Default for RunningConfig {
    fn default() -> Self {
        Self { mode: RunningMode::Recent, recent_count: 3 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceConfig {
    pub theme: ThemeMode,
    pub corner_radius: f32,
    /// Opacité du socle « verre » (0.0 – 1.0).
    pub shelf_opacity: f32,
    pub show_labels: bool,
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self { theme: ThemeMode::System, corner_radius: 18.0, shelf_opacity: 0.55, show_labels: true }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderConfig {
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Identifiants de fichiers `.desktop` épinglés, dans l'ordre d'affichage.
    pub pinned: Vec<AppId>,
    pub dock: DockConfig,
    pub magnification: MagnificationConfig,
    pub running: RunningConfig,
    pub appearance: AppearanceConfig,
    pub render: RenderConfig,
    pub stacks: Vec<StackConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            // Les entrées absentes du système sont ignorées à l'affichage.
            pinned: ["nemo.desktop", "firefox.desktop", "org.gnome.Terminal.desktop"].map(String::from).to_vec(),
            dock: DockConfig::default(),
            magnification: MagnificationConfig::default(),
            running: RunningConfig::default(),
            appearance: AppearanceConfig::default(),
            render: RenderConfig::default(),
            stacks: vec![StackConfig { path: "~/Downloads".into(), label: None, display: StackDisplay::Fan }],
        }
    }
}

impl Config {
    pub fn default_path() -> PathBuf {
        dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("dockcraft").join("config.toml")
    }

    /// Charge le fichier ; s'il n'existe pas, renvoie la configuration par défaut.
    pub fn load_or_default(path: &Path) -> Result<Self, ConfigError> {
        match fs::read_to_string(path) {
            Ok(text) => {
                let mut cfg: Config = toml::from_str(&text).map_err(|source| ConfigError::Parse { path: path.into(), source })?;
                cfg.sanitize();
                Ok(cfg)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(ConfigError::Io { path: path.into(), source }),
        }
    }

    /// Écriture atomique (fichier temporaire + rename).
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let io_err = |source| ConfigError::Io { path: path.into(), source };
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(io_err)?;
        }
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, toml::to_string_pretty(self)?).map_err(io_err)?;
        fs::rename(&tmp, path).map_err(io_err)
    }

    /// Borne les valeurs aberrantes plutôt que de refuser le fichier.
    pub fn sanitize(&mut self) {
        self.dock.icon_size = self.dock.icon_size.clamp(16.0, 160.0);
        self.dock.spacing = self.dock.spacing.clamp(0.0, 40.0);
        self.dock.margin = self.dock.margin.clamp(0.0, 80.0);
        self.dock.padding = self.dock.padding.clamp(0.0, 40.0);
        self.magnification.factor = self.magnification.factor.clamp(1.0, 4.0);
        self.magnification.sigma_icons = self.magnification.sigma_icons.clamp(0.5, 6.0);
        self.appearance.shelf_opacity = self.appearance.shelf_opacity.clamp(0.0, 1.0);
        self.appearance.corner_radius = self.appearance.corner_radius.clamp(0.0, 60.0);
    }
}

/// Remplace un `~` initial par le répertoire personnel.
pub fn expand_tilde(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
        None if path == "~" => dirs::home_dir().unwrap_or_default(),
        None => PathBuf::from(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_roundtrips_through_toml() {
        let cfg = Config::default();
        let text = toml::to_string_pretty(&cfg).expect("sérialisation");
        let back: Config = toml::from_str(&text).expect("relecture");
        assert_eq!(cfg, back);
    }

    #[test]
    fn partial_file_uses_defaults() {
        let cfg: Config = toml::from_str("[dock]\nposition = \"left\"\n").unwrap();
        assert_eq!(cfg.dock.position, DockPosition::Left);
        assert_eq!(cfg.dock.icon_size, 48.0);
        assert!(cfg.magnification.enabled);
    }

    #[test]
    fn sanitize_clamps() {
        let mut cfg = Config::default();
        cfg.magnification.factor = 99.0;
        cfg.dock.icon_size = 1.0;
        cfg.sanitize();
        assert_eq!(cfg.magnification.factor, 4.0);
        assert_eq!(cfg.dock.icon_size, 16.0);
    }
}
