//! Cœur indépendant de la plateforme et du rendu : aucune dépendance X11 / egui ici.

pub mod config;
pub mod geometry;
pub mod i18n;
pub mod ipc;
pub mod magnify;
pub mod model;

pub use config::{Config, ConfigError, ConfigEvent, ConfigStore, DockConfig, DockPosition, HideMode, ThemeMode};
pub use geometry::PxRect;
pub use i18n::LocaleMeta;
pub use model::{AppCatalog, AppId, DockItem, DockLayout, DockModel, IconRef, ItemKind, WindowId, WindowInfo};
