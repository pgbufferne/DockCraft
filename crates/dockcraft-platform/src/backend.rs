//! Le contrat entre l'UI et le système de fenêtres.

use std::sync::{Arc, mpsc::Sender};

use dockcraft_core::{DockPosition, PxRect, WindowId, WindowInfo};

#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    #[error("connexion au serveur d'affichage: {0}")]
    Connection(String),
    #[error("requête échouée: {0}")]
    Protocol(String),
    #[error("« {feature} » n'est pas pris en charge par le backend {backend}")]
    Unsupported { backend: &'static str, feature: &'static str },
    #[error("la fenêtre {0:#x} n'existe plus")]
    NoSuchWindow(u64),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, BackendError>;

/// Identifiant natif de la fenêtre du Dock (XID sous X11 et GNOME/XWayland, HWND sous Windows, surface layer-shell sous Wayland).
pub type NativeWindowId = u64;

/// Fonction appelée par le thread d'événements pour réveiller la boucle UI.
pub type WakeFn = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorInfo {
    pub name: String,
    pub rect: PxRect,
    pub primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenInfo {
    /// Taille totale de l'écran virtuel (racine X11), en pixels.
    pub size: (u32, u32),
    pub monitors: Vec<MonitorInfo>,
}

impl ScreenInfo {
    pub fn primary(&self) -> &MonitorInfo {
        self.monitors.iter().find(|m| m.primary).unwrap_or(&self.monitors[0])
    }
}

/// Image d'icône RGBA 8 bits, **alpha prémultiplié**.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconImage {
    pub width: u32,
    pub height: u32,
    pub rgba_premultiplied: Vec<u8>,
}

impl IconImage {
    /// Convertit des pixels `0xAARRGGBB` (alpha non prémultiplié, format `_NET_WM_ICON`).
    pub fn from_argb32(width: u32, height: u32, argb: &[u32]) -> Self {
        let mut out = Vec::with_capacity(argb.len() * 4);
        for &p in argb {
            let (a, r, g, b) = ((p >> 24) & 0xff, (p >> 16) & 0xff, (p >> 8) & 0xff, p & 0xff);
            let premul = |c: u32| ((c * a + 127) / 255) as u8;
            out.extend_from_slice(&[premul(r), premul(g), premul(b), a as u8]);
        }
        Self { width, height, rgba_premultiplied: out }
    }
}

/// Réservation d'espace EWMH (`_NET_WM_STRUT_PARTIAL`) : les fenêtres maximisées
/// s'arrêtent avant cette zone. Toutes les valeurs sont en pixels, **mesurées depuis
/// le bord de l'écran virtuel** (et non du moniteur) — d'où `for_edge`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StrutReservation {
    pub left: u32,
    pub right: u32,
    pub top: u32,
    pub bottom: u32,
    pub left_start_y: u32,
    pub left_end_y: u32,
    pub right_start_y: u32,
    pub right_end_y: u32,
    pub top_start_x: u32,
    pub top_end_x: u32,
    pub bottom_start_x: u32,
    pub bottom_end_x: u32,
}

impl StrutReservation {
    /// `thickness` : épaisseur à réserver à partir du bord du *moniteur* ;
    /// `monitor` : rectangle du moniteur portant le Dock ; `screen` : taille de l'écran virtuel.
    pub fn for_edge(edge: DockPosition, thickness: u32, monitor: PxRect, screen: (u32, u32)) -> Self {
        let (mx, my) = (monitor.x.max(0) as u32, monitor.y.max(0) as u32);
        let (mr, mb) = (monitor.right().max(0) as u32, monitor.bottom().max(0) as u32);
        let mut s = Self::default();
        match edge {
            DockPosition::Top => {
                s.top = thickness + my;
                s.top_start_x = mx;
                s.top_end_x = mr.saturating_sub(1);
            }
            DockPosition::Bottom => {
                s.bottom = thickness + screen.1.saturating_sub(mb);
                s.bottom_start_x = mx;
                s.bottom_end_x = mr.saturating_sub(1);
            }
            DockPosition::Left => {
                s.left = thickness + mx;
                s.left_start_y = my;
                s.left_end_y = mb.saturating_sub(1);
            }
            DockPosition::Right => {
                s.right = thickness + screen.0.saturating_sub(mr);
                s.right_start_y = my;
                s.right_end_y = mb.saturating_sub(1);
            }
        }
        s
    }

    /// Ordre imposé par la spécification : left, right, top, bottom, puis les 8 bornes.
    pub fn to_partial(&self) -> [u32; 12] {
        [
            self.left,
            self.right,
            self.top,
            self.bottom,
            self.left_start_y,
            self.left_end_y,
            self.right_start_y,
            self.right_end_y,
            self.top_start_x,
            self.top_end_x,
            self.bottom_start_x,
            self.bottom_end_x,
        ]
    }

    /// Ancienne propriété `_NET_WM_STRUT`, lue par les gestionnaires qui ignorent la variante partielle.
    pub fn to_legacy(&self) -> [u32; 4] {
        [self.left, self.right, self.top, self.bottom]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DesktopSnapshot {
    pub windows: Vec<WindowInfo>,
    pub active: Option<WindowId>,
    /// Position absolue et taille de la fenêtre active (si elle est visible) : sert au masquage intelligent.
    pub active_geometry: Option<PxRect>,
    /// Applications tournant en arrière-plan / systray sans fenêtre visible (ex. Discord, Spotify, Steam).
    pub background_apps: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendEvent {
    /// La liste des fenêtres, la fenêtre active ou un titre/état a changé.
    Snapshot(DesktopSnapshot),
    /// Géométrie des moniteurs modifiée (RandR) : l'UI doit repositionner le Dock.
    ScreenChanged,
    /// La fenêtre active a été déplacée ou redimensionnée (événement léger, sans relecture des propriétés).
    ActiveGeometry(Option<PxRect>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub struts: bool,
    pub input_region: bool,
    pub window_list: bool,
    pub minimize: bool,
    /// Le Dock place sa fenêtre et peut relire sa géométrie (`place_window` + `window_geometry`). L'UI s'en sert aussi pour
    /// proposer le masquage intelligent et l'aperçu en miniatures. Sous Wayland : `true` seulement si le compositeur permet
    /// de savoir quand la fenêtre active recouvre le Dock (`dockcraft_dock_v1`, ou à défaut maximisée / plein écran).
    /// Sous GNOME : toujours `false` (le pont ne place pas le Dock lui-même).
    pub positioning: bool,
}

/// Opérations dont le Dock a besoin ; toutes prennent `&self` (backend partagé entre threads).
///
/// Les coordonnées sont en pixels physiques, absolues (écran virtuel), sauf pour `set_input_region`, `set_dodge_rect` et
/// `set_window_icon_geometry`, qui les prennent locales à la surface du Dock.
pub trait DesktopBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities;

    /// Moniteurs et taille de l'écran virtuel.
    fn screen_info(&self) -> Result<ScreenInfo>;

    /// Zone exacte de la barre au repos (pixels physiques relatifs à la fenêtre du dock) utilisée pour le
    /// masquage intelligent sous Wayland (`dockcraft_dock_v1`). Ignoré sur les plateformes qui exposent `positioning`.
    fn set_dodge_rect(&self, _window: NativeWindowId, _rect: Option<PxRect>) -> Result<()> {
        Ok(())
    }
    /// Type « dock », état « sticky / au-dessus / hors barre des tâches », tous bureaux virtuels.
    fn setup_dock_window(&self, window: NativeWindowId, edge: DockPosition) -> Result<()>;

    /// Retire les bordures et coins arrondis natifs du WM (ex. Windows 11 DWM) sur une fenêtre secondaire.
    fn setup_popup_window(&self, _window: NativeWindowId) -> Result<()> {
        Ok(())
    }
    /// Variante par titre de fenêtre (utile pour les viewports secondaires egui sous Windows).
    fn setup_popup_window_by_title(&self, _title: &str) -> Result<bool> {
        Ok(false)
    }
    /// Position absolue (racine) et taille réelles de la fenêtre, telles que le gestionnaire de
    /// fenêtres les a appliquées — qui peuvent différer de la demande.
    fn window_geometry(&self, window: NativeWindowId) -> Result<PxRect>;
    /// Place la fenêtre en pixels physiques (indépendamment du facteur d'échelle du toolkit).
    fn place_window(&self, window: NativeWindowId, rect: PxRect) -> Result<()>;
    /// `Some` : réserve l'espace ; `None` : libère (mode masquage automatique).
    fn reserve_space(&self, window: NativeWindowId, strut: Option<StrutReservation>) -> Result<()>;
    /// Restreint la zone cliquable (le reste laisse passer les clics) ; `None` = fenêtre entière.
    fn set_input_region(&self, window: NativeWindowId, region: Option<&[PxRect]>) -> Result<()>;

    /// Fenêtres ouvertes, ordre de mappage, fenêtres « normales » uniquement.
    fn snapshot(&self) -> Result<DesktopSnapshot>;
    /// Lance un thread qui envoie un [`BackendEvent`] à chaque changement (coalescés) puis appelle `wake`.
    fn start_event_stream(&self, tx: Sender<BackendEvent>, wake: WakeFn) -> Result<()>;

    fn activate_window(&self, id: WindowId) -> Result<()>;
    fn minimize_window(&self, id: WindowId) -> Result<()>;
    fn close_window(&self, id: WindowId) -> Result<()>;
    /// Fenêtres normales visibles (ni minimisées, ni le Dock), de la plus basse à la plus haute.
    /// Vide si la plateforme n'expose pas l'empilement (GNOME, Wayland générique).
    ///
    /// Le résultat est opaque, à rendre tel quel à `restore_stacking` : sous Wayland avec `dockcraft_dock_v1` v2, c'est la
    /// sentinelle `[WindowId(u64::MAX)]` (la pile est mémorisée par le compositeur) et non une liste de fenêtres.
    fn stacking_order(&self) -> Result<Vec<WindowId>> {
        Ok(Vec::new())
    }
    /// Remet les fenêtres encore existantes dans l'ordre donné (du bas vers le haut), sans voler le focus.
    /// Au mieux : une fenêtre disparue ou qui refuse d'être déplacée est ignorée.
    fn restore_stacking(&self, _order: &[WindowId]) -> Result<()> {
        Ok(())
    }
    /// Icône embarquée par la fenêtre (repli quand le thème n'en fournit pas).
    fn window_icon(&self, id: WindowId, min_size: u32) -> Result<Option<IconImage>>;
    /// Capture une miniature visuelle (RGBA prémultiplié) d'une fenêtre ouverte.
    /// Par défaut : non pris en charge (retourne `Ok(None)`).
    fn window_thumbnail(&self, _id: WindowId, _max_w: u32, _max_h: u32) -> Result<Option<IconImage>> {
        Ok(None)
    }
    /// Indique si un bouton de la souris est actuellement enfoncé (pour fermer les menus au clic extérieur).
    /// Sondé sous X11 et Windows ; `false` ailleurs.
    fn any_pointer_button_down(&self) -> bool {
        false
    }
    /// Indice optionnel : rectangle (pixels physiques, **local à la surface** `dock_window`, origine en haut à gauche)
    /// de l'icône du Dock qui représente la fenêtre `id`. Le compositeur s'en sert comme cible de
    /// l'animation de minimisation (Wayland : `zwlr_foreign_toplevel_handle_v1.set_rectangle`).
    /// Par défaut : sans effet — un simple indice ne doit jamais faire échouer un backend qui l'ignore.
    fn set_window_icon_geometry(&self, _id: WindowId, _dock_window: NativeWindowId, _rect: PxRect) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strut_bottom_single_monitor() {
        let s = StrutReservation::for_edge(DockPosition::Bottom, 70, PxRect::new(0, 0, 1920, 1080), (1920, 1080));
        assert_eq!(s.to_partial(), [0, 0, 0, 70, 0, 0, 0, 0, 0, 0, 0, 1919]);
        assert_eq!(s.to_legacy(), [0, 0, 0, 70]);
    }

    #[test]
    fn strut_is_measured_from_the_virtual_screen_edge() {
        // Deux moniteurs côte à côte ; le second est plus court (décalé vers le haut).
        let right_mon = PxRect::new(1920, 0, 1280, 800);
        let s = StrutReservation::for_edge(DockPosition::Bottom, 70, right_mon, (3200, 1080));
        assert_eq!(s.bottom, 70 + (1080 - 800));
        assert_eq!((s.bottom_start_x, s.bottom_end_x), (1920, 3199));
        let l = StrutReservation::for_edge(DockPosition::Left, 70, right_mon, (3200, 1080));
        assert_eq!((l.left, l.left_start_y, l.left_end_y), (70 + 1920, 0, 799));
        let r = StrutReservation::for_edge(DockPosition::Right, 70, PxRect::new(0, 0, 1920, 1080), (3200, 1080));
        assert_eq!(r.right, 70 + 1280);
    }

    #[test]
    fn argb_is_premultiplied() {
        let img = IconImage::from_argb32(1, 2, &[0x80ff0000, 0xff00ff00]);
        assert_eq!(&img.rgba_premultiplied[..4], &[128, 0, 0, 128]);
        assert_eq!(&img.rgba_premultiplied[4..], &[0, 255, 0, 255]);
    }
}
