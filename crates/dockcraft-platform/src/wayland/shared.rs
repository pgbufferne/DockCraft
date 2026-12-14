//! État partagé entre le thread d'événements Wayland et les appels (`Send + Sync`) du backend.

use super::compat::{self, EventSender};
use super::layout::{self, Edge, Rect};
use super::state::State;
use crate::backend::{DesktopSnapshot, WakeFn};
use crate::desktop_entry::{DesktopIndex, WindowHints};
use smithay_client_toolkit::compositor::CompositorState;
use smithay_client_toolkit::reexports::protocols::wp::{
    fractional_scale::v1::client::{wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, wp_fractional_scale_v1::WpFractionalScaleV1},
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};
use smithay_client_toolkit::reexports::client::protocol::{wl_output::WlOutput, wl_seat::WlSeat, wl_surface::WlSurface};
use smithay_client_toolkit::reexports::client::{Connection, Proxy, QueueHandle};
use smithay_client_toolkit::seat::pointer::{CursorIcon, ThemedPointer};
use smithay_client_toolkit::shell::wlr_layer::{LayerShell, LayerSurface};
use std::sync::{Arc, Mutex, MutexGuard};
use smithay_client_toolkit::reexports::protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1;

/// Tout ce qui est `Send + Sync` et accessible depuis n'importe quel thread.
pub struct Inner {
    pub conn: Connection,
    pub qh: QueueHandle<State>,
    pub compositor: CompositorState,
    pub layer_shell: Option<LayerShell>,
    pub frac_manager: Option<WpFractionalScaleManagerV1>,
    pub viewporter: Option<WpViewporter>,
    pub index: Arc<DesktopIndex>,
    pub shared: Mutex<Shared>,
}

impl Inner {
    pub fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[derive(Default)]
pub struct Shared {
    pub outputs: Vec<OutputRec>,
    pub toplevels: Vec<Toplevel>,
    pub has_toplevel_manager: bool,
    pub seat: Option<WlSeat>,
    pub dock: Option<Dock>,
    pub stream: Option<Stream>,
    pub host: Option<HostSink>,
    /// Pointeur du seat avec gestion du curseur : `wp_cursor_shape_v1` si le compositeur l'expose,
    /// sinon thème `wl_cursor` + `wl_shm` (repli fourni par sctk).
    pub themed: Option<ThemedPointer>,
    /// Le pointeur est actuellement sur la surface du dock (un curseur ne peut être posé qu'après un `enter`).
    pub pointer_inside: bool,
    pub cursor: HostCursor,
    pub last_sent: Option<Vec<View>>,
    pub alive: bool,
}

/// Curseur demandé par l'hôte (traduction de `egui::CursorIcon`, `None` d'egui = `Hidden`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostCursor {
    Icon(CursorIcon),
    Hidden,
}

impl Default for HostCursor {
    fn default() -> Self {
        Self::Icon(CursorIcon::Default)
    }
}

/// Modificateurs clavier courants (maintenus ou « collants », hors verrous comme Verr. Maj).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostModifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub logo: bool,
}

impl HostModifiers {
    /// Depuis les masques de `wl_keyboard.modifiers`. Sans `xkbcommon` on n'a pas la table du keymap : on utilise les
    /// positions conventionnelles des keymaps xkb standard (Shift = bit 0, Control = bit 2, Mod1 = Alt = bit 3,
    /// Mod4 = Logo = bit 6). Les verrous (`mods_locked` : Verr. Maj, Verr. Num) sont volontairement ignorés.
    pub fn from_xkb(depressed: u32, latched: u32) -> Self {
        let m = depressed | latched;
        Self { shift: m & 0x1 != 0, ctrl: m & 0x4 != 0, alt: m & 0x8 != 0, logo: m & 0x40 != 0 }
    }
}

/// Politique de focus clavier de la surface du dock (`zwlr_layer_surface_v1.set_keyboard_interactivity`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HostKeyboard {
    /// Jamais de focus clavier (défaut) : le dock ne vole pas le focus à l'application active, mais le compositeur
    /// ne lui envoie alors **aucun** modificateur ni touche.
    #[default]
    None,
    /// Le dock prend le focus clavier quand on clique dessus (nécessite layer-shell ≥ 4).
    OnDemand,
    /// Focus clavier permanent tant que la surface est affichée (ex. lanceur plein écran).
    Exclusive,
}

/// Bouton de souris, indépendamment des codes evdev.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostButton {
    Primary,
    Secondary,
    Middle,
    Extra1,
    Extra2,
}

/// Événements de la surface du dock, à destination de l'hôte de rendu (`host_events`).
/// Coordonnées en pixels **logiques** locaux à la surface (Wayland ne donne rien d'autre).
#[derive(Clone, Debug, PartialEq)]
pub enum HostEvent {
    /// Taille logique confirmée par le compositeur et facteur d'échelle, éventuellement fractionnaire
    /// (`wp_fractional_scale_v1`) ; taille du buffer = `round(taille × échelle)`.
    Configure { size: (u32, u32), scale: f32 },
    PointerMoved { x: f32, y: f32 },
    PointerLeft,
    Button { pressed: bool, button: HostButton },
    /// Défilement en points logiques, convention winit/egui : `dy > 0` = molette vers le haut.
    Scroll { dx: f32, dy: f32 },
    /// Modificateurs clavier : n'arrive que pendant que le dock a le focus clavier (voir [`HostKeyboard`]).
    Modifiers(HostModifiers),
    /// Le compositeur a fermé la surface (ex. écran débranché) : l'hôte doit s'arrêter ou se recréer.
    Closed,
}

#[derive(Clone)]
pub struct HostSink {
    pub tx: std::sync::mpsc::Sender<HostEvent>,
    pub wake: WakeFn,
}

#[derive(Clone)]
pub struct Stream {
    pub tx: EventSender,
    pub wake: WakeFn,
}

pub struct OutputRec {
    pub wl: WlOutput,
    pub name: String,
    /// Rectangle logique absolu (espace global du compositeur).
    pub logical: Rect,
    /// Échelle entière (`wl_output.scale`) : une échelle fractionnaire n'est annoncée que par surface.
    pub scale: f32,
}

#[derive(Clone, Default)]
pub struct Fields {
    pub title: String,
    pub app_id: String,
    pub minimized: bool,
    pub activated: bool,
    pub has_parent: bool,
}

pub struct Toplevel {
    pub handle: ZwlrForeignToplevelHandleV1,
    pub id: u64,
    /// Double buffer du protocole : les événements écrivent ici, `done` copie vers `current`.
    pub pending: Fields,
    pub current: Fields,
    pub ready: bool,
}

/// Vue comparable d'une fenêtre (sert à n'émettre un `Snapshot` que si quelque chose a changé).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct View {
    pub id: u64,
    pub title: String,
    pub app_id: String,
    pub minimized: bool,
    pub activated: bool,
}

pub struct Dock {
    pub layer: LayerSurface,
    pub surface: WlSurface,
    pub edge: Edge,
    /// Distance au bord d'ancrage (logique).
    pub margin: i32,
    /// Taille demandée (logique).
    pub requested: (i32, i32),
    /// Dernière taille confirmée par le compositeur (`None` tant que le 1er `configure` n'est pas arrivé).
    pub configured: Option<(i32, i32)>,
    /// `reserve_space(Some(_))` actif : la zone exclusive suit la taille.
    pub reserve: bool,
    pub output: Option<WlOutput>,
    /// Échelle effective du dock : fractionnaire si `wp_fractional_scale_v1` l'a annoncée, sinon entière.
    pub scale: f32,
    /// `true` dès qu'un `preferred_scale` est reçu : le buffer reste à l'échelle 1 et `viewport` fixe la taille logique.
    pub fractional: bool,
    pub viewport: Option<WpViewport>,
    /// Garde l'objet vivant (sa destruction annulerait les `preferred_scale`).
    pub frac_obj: Option<WpFractionalScaleV1>,
    pub keyboard: HostKeyboard,
}

impl Dock {
    /// Identifiant natif exposé à l'UI : le pointeur `wl_surface`.
    pub fn key(&self) -> u64 {
        self.surface.id().as_ptr() as usize as u64
    }
    pub fn size(&self) -> (i32, i32) {
        self.configured.filter(|s| s.0 > 0 && s.1 > 0).unwrap_or(self.requested)
    }
    pub fn zone(&self) -> i32 {
        if self.reserve {
            layout::exclusive_zone(self.edge, self.margin, self.size())
        } else {
            0
        }
    }
}

impl Shared {
    /// Pose le curseur voulu si le pointeur est sur le dock. À rappeler à chaque `enter` : le compositeur
    /// oublie le curseur du client dès que le pointeur sort.
    pub fn apply_cursor(&self, conn: &Connection) {
        let (true, Some(p)) = (self.pointer_inside, self.themed.as_ref()) else { return };
        let res = match self.cursor {
            HostCursor::Icon(i) => p.set_cursor(conn, i),
            HostCursor::Hidden => p.hide_cursor(),
        };
        if let Err(e) = res {
            tracing::debug!("curseur non appliqué : {e}");
        }
    }

    /// Sortie du dock : celle où le compositeur l'a placé, sinon la première connue.
    pub fn dock_output(&self) -> Option<&OutputRec> {
        let dock = self.dock.as_ref()?;
        dock.output
            .as_ref()
            .and_then(|o| self.outputs.iter().find(|r| &r.wl == o))
            .or_else(|| self.outputs.first())
    }

    /// Rectangle logique absolu théorique du dock + échelle de sa sortie.
    pub fn dock_rect(&self) -> Option<(Rect, f32)> {
        let dock = self.dock.as_ref()?;
        let out = self.dock_output()?;
        Some((layout::surface_rect(out.logical, dock.edge, dock.margin, dock.size()), dock.scale))
    }

    /// Échelle à appliquer à une sortie : celle du dock (éventuellement fractionnaire) pour sa propre sortie,
    /// l'échelle entière annoncée pour les autres.
    pub fn output_scale(&self, o: &OutputRec) -> f32 {
        match (&self.dock, self.dock_output()) {
            (Some(d), Some(dock_out)) if std::ptr::eq(dock_out, o) => d.scale,
            _ => o.scale,
        }
    }

    pub fn toplevel(&self, id: u64) -> Option<&Toplevel> {
        self.toplevels.iter().find(|t| t.id == id)
    }
}

/// Le dock lui-même (et ses fenêtres de menu/préférences) ne doit jamais apparaître dans la liste.
/// `foreign-toplevel` n'expose pas le PID : on se base sur l'app_id (l'hôte doit le poser à `dockcraft`).
pub fn is_own_window(app_id: &str) -> bool {
    app_id.to_ascii_lowercase().contains("dockcraft")
}

/// Fenêtres « normales » dans l'ordre d'apparition : prêtes (1er `done` reçu), sans parent (pas de
/// dialogue), hors fenêtres du dock.
pub fn views(sh: &Shared) -> Vec<View> {
    sh.toplevels
        .iter()
        .filter(|t| t.ready && !t.current.has_parent && !is_own_window(&t.current.app_id))
        .map(|t| View {
            id: t.id,
            title: t.current.title.clone(),
            app_id: t.current.app_id.clone(),
            minimized: t.current.minimized,
            activated: t.current.activated,
        })
        .collect()
}

/// Rattache l'app_id Wayland à une entrée `.desktop` (même chaîne que `AppEntry.id`).
pub fn resolve_app_id(index: &DesktopIndex, app_id: &str) -> Option<String> {
    if app_id.is_empty() {
        return None;
    }
    let hints = WindowHints { wm_class: Some(app_id), wm_instance: None, gtk_application_id: Some(app_id), pid: None };
    index.resolve(&hints).map(|e| e.id.clone())
}

pub fn build_snapshot(views: &[View], index: &DesktopIndex) -> DesktopSnapshot {
    let windows = views
        .iter()
        .map(|v| compat::window_info(v.id, &v.title, &v.app_id, v.minimized, resolve_app_id(index, &v.app_id)))
        .collect();
    compat::snapshot(windows, views.iter().find(|v| v.activated).map(|v| v.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_windows_are_excluded() {
        assert!(is_own_window("dockcraft"));
        assert!(is_own_window("io.github.someone.DockCraft"));
        assert!(!is_own_window("firefox"));
        assert!(!is_own_window(""));
    }
}

#[cfg(test)]
mod modifier_tests {
    use super::HostModifiers;

    #[test]
    fn xkb_masks() {
        assert_eq!(HostModifiers::from_xkb(0, 0), HostModifiers::default());
        assert_eq!(HostModifiers::from_xkb(0x1, 0), HostModifiers { shift: true, ..Default::default() });
        assert_eq!(HostModifiers::from_xkb(0x4 | 0x8, 0), HostModifiers { ctrl: true, alt: true, ..Default::default() });
        assert_eq!(HostModifiers::from_xkb(0, 0x40), HostModifiers { logo: true, ..Default::default() }); // collant
        // Verr. Maj (Lock = 0x2) et Verr. Num (Mod2 = 0x10) ne sont pas des modificateurs d'action.
        assert_eq!(HostModifiers::from_xkb(0x2 | 0x10, 0), HostModifiers::default());
    }
}
