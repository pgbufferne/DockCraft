//! État partagé entre le thread d'événements Wayland et les appels (`Send + Sync`) du backend.

use super::compat::{self, EventSender};
use super::layout::{self, Edge, Rect};
use super::state::State;
use crate::backend::{DesktopSnapshot, WakeFn};
use crate::desktop_entry::{DesktopIndex, WindowHints};
use smithay_client_toolkit::compositor::CompositorState;
use smithay_client_toolkit::reexports::client::protocol::{wl_output::WlOutput, wl_seat::WlSeat, wl_surface::WlSurface};
use smithay_client_toolkit::reexports::client::{Connection, Proxy, QueueHandle};
use smithay_client_toolkit::reexports::protocols::wp::{
    fractional_scale::v1::client::{wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, wp_fractional_scale_v1::WpFractionalScaleV1},
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};
use smithay_client_toolkit::reexports::protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1;
use smithay_client_toolkit::seat::pointer::{CursorIcon, ThemedPointer};
use smithay_client_toolkit::shell::wlr_layer::{LayerShell, LayerSurface};
use smithay_client_toolkit::shell::xdg::{XdgShell, popup::Popup, window::Window};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

/// Tout ce qui est `Send + Sync` et accessible depuis n'importe quel thread.
pub struct Inner {
    pub conn: Connection,
    pub qh: QueueHandle<State>,
    pub compositor: CompositorState,
    pub layer_shell: Option<LayerShell>,
    pub xdg_shell: Option<XdgShell>,
    pub frac_manager: Option<WpFractionalScaleManagerV1>,
    pub viewporter: Option<WpViewporter>,
    pub index: Arc<DesktopIndex>,
    /// Gestionnaires de capture (miniatures) ; `None` si le compositeur ne les annonce pas.
    pub capture: Option<super::capture::Captures>,
    /// `dockcraft_dock_v1` ; `None` hors dockcraft-wm.
    pub dodge_manager: Option<super::dodge::ZdockcraftDockManagerV1>,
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
    /// Fenêtres vues par `ext-foreign-toplevel-list-v1` (poignées de capture), rapprochées de `toplevels` par `capture::match_ext`.
    pub ext_toplevels: Vec<super::capture::ExtToplevel>,
    pub ext_next: u64,
    pub has_toplevel_manager: bool,
    pub seat: Option<WlSeat>,
    pub dock: Option<Dock>,
    pub stream: Option<Stream>,
    pub host: Option<HostSink>,
    /// Pointeur du seat avec gestion du curseur : `wp_cursor_shape_v1` si le compositeur l'expose,
    /// sinon thème `wl_cursor` + `wl_shm` (repli fourni par sctk).
    pub themed: Option<ThemedPointer>,
    /// Clé de la surface (dock ou secondaire) actuellement sous le pointeur : un curseur ne peut être posé qu'après un `enter`.
    pub pointer_on: Option<u64>,
    /// Curseur voulu par surface (chaque contexte egui a le sien).
    pub cursors: HashMap<u64, HostCursor>,
    /// Surfaces secondaires ouvertes (popups, overlay du lanceur, fenêtre de préférences).
    pub secondary: Vec<Secondary>,
    /// Surface qui a le focus clavier (dock en `OnDemand`/`Exclusive`, overlay, préférences).
    pub kb_focus: Option<u64>,
    /// Dernier keymap reçu : (génération, texte xkb) ; rejoué à chaque `enter` clavier.
    pub keymap: Option<(u64, Arc<[u8]>)>,
    /// (débit en Hz, délai initial en ms) de répétition des touches.
    pub repeat: Option<(i32, i32)>,
    /// Numéro de série du dernier appui de bouton : exigé par `xdg_popup.grab`.
    pub last_press_serial: u32,
    pub last_sent: Option<DesktopSnapshot>,
    /// Rectangle du dock déclaré au compositeur (`dockcraft_dock_v1`) et sa réponse.
    pub zone: Option<super::dodge::DockZone>,
    /// `false` dès que la connexion au compositeur est perdue (définitif).
    pub alive: bool,
    /// Retraits successifs de la surface du dock sans `configure` entre-temps : espace les recréations.
    pub reopen_attempts: u32,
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
    Configure {
        size: (u32, u32),
        scale: f32,
    },
    PointerMoved {
        x: f32,
        y: f32,
    },
    PointerLeft,
    Button {
        pressed: bool,
        button: HostButton,
    },
    /// Défilement en points logiques, convention winit/egui : `dy > 0` = molette vers le haut.
    Scroll {
        dx: f32,
        dy: f32,
    },
    /// Modificateurs clavier : n'arrive que pendant que le dock a le focus clavier (voir [`HostKeyboard`]).
    Modifiers(HostModifiers),
    /// Keymap xkb (format texte v1) du clavier du seat, rejoué à chaque entrée du focus clavier ; `generation` ne change
    /// que si le keymap change (l'hôte n'a donc à le recompiler que dans ce cas).
    KeyboardKeymap {
        generation: u64,
        text: Arc<[u8]>,
    },
    /// Masques xkb bruts de `wl_keyboard.modifiers` (à injecter dans `xkb_state_update_mask`).
    KeyboardModifiers {
        depressed: u32,
        latched: u32,
        locked: u32,
        group: u32,
    },
    /// Touche enfoncée / relâchée : code evdev brut (`xkb_keycode = keycode + 8`). Pas de répétition automatique :
    /// c'est à l'hôte de la générer (`KeyboardRepeat`).
    Key {
        keycode: u32,
        pressed: bool,
    },
    /// Débit (Hz) et délai initial (ms) de répétition annoncés par le compositeur ; `rate == 0` : pas de répétition.
    KeyboardRepeat {
        rate: i32,
        delay: i32,
    },
    /// La surface perd le focus clavier : toutes les touches sont considérées relâchées.
    KeyboardLeft,
    /// Un glisser-déposer `text/uri-list` survole la surface (coordonnées locales, points logiques).
    DragHover {
        x: f32,
        y: f32,
    },
    /// Le glisser-déposer a quitté la surface sans déposer.
    DragLeft,
    /// Dépôt de fichiers/dossiers (`text/uri-list`) : position locale en points logiques et chemins décodés des URI `file://`.
    Drop {
        x: f32,
        y: f32,
        paths: Vec<PathBuf>,
    },
    /// Le compositeur a fermé la surface (ex. écran débranché). Pour le dock : libérer la surface GPU, puis attendre
    /// [`HostEvent::Reopen`].
    Closed,
    /// La surface du dock a été retirée et une sortie est disponible : rappeler `host_handles` pour la recréer.
    Reopen,
    /// La connexion au compositeur est perdue : l'hôte doit s'arrêter en erreur, sans rien redessiner.
    Disconnected,
    /// Position d'un popup, relative à son parent (géométrie), annoncée par le compositeur (`xdg_popup.configure`) : sert à
    /// poser un sous-menu sur son parent. Précède le `Configure` correspondant.
    Placed {
        x: i32,
        y: i32,
    },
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
    pub maximized: bool,
    pub fullscreen: bool,
    /// Sorties où la fenêtre est affichée (`output_enter` / `output_leave`).
    pub outputs: Vec<WlOutput>,
}

pub struct Toplevel {
    pub handle: ZwlrForeignToplevelHandleV1,
    pub id: u64,
    /// Dernier rectangle d'icône transmis (physique, local au dock) : rejoué si la surface du dock est recréée.
    pub icon_rect: Option<dockcraft_core::PxRect>,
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
    /// Si la fenêtre est maximisée ou en plein écran : rectangle physique `(x, y, w, h)` de la sortie qu'elle recouvre.
    pub cover: Option<(i32, i32, i32, i32)>,
}

/// Objet de rôle d'une surface secondaire. Le détruire (drop) détruit aussi sa `wl_surface`.
pub enum Role {
    Popup(Popup),
    Overlay(LayerSurface),
    Toplevel(Window),
}

/// Surface secondaire : popup (`xdg_popup` fils du dock), overlay du lanceur (layer-shell `overlay`) ou fenêtre `xdg_toplevel`.
pub type FracObj = WpFractionalScaleV1;
pub type Viewport = WpViewport;

pub struct Secondary {
    pub key: u64,
    pub surface: WlSurface,
    pub role: Role,
    pub sink: HostSink,
    /// Taille logique demandée (utilisée tant que le compositeur n'impose rien).
    pub requested: (i32, i32),
    pub configured: Option<(i32, i32)>,
    pub scale: f32,
    pub fractional: bool,
    pub viewport: Option<WpViewport>,
    pub frac_obj: Option<WpFractionalScaleV1>,
}

impl Secondary {
    pub fn is_popup(&self, p: &Popup) -> bool {
        matches!(&self.role, Role::Popup(x) if x == p)
    }
    /// Libère les objets protocolaires dans l'ordre : viewport, fractional-scale, puis rôle (donc `wl_surface`).
    pub fn destroy(self) {
        if let Some(v) = &self.viewport {
            v.destroy();
        }
        if let Some(f) = &self.frac_obj {
            f.destroy();
        }
        drop(self.role);
    }
}

pub struct Dock {
    /// `NativeWindowId` exposé à l'UI : le pointeur de la **première** `wl_surface`, conservé quand elle est recréée.
    pub id: u64,
    /// Le compositeur a retiré la surface ; elle reste en vie jusqu'à ce que l'hôte la remplace (`host_handles`).
    pub lost: bool,
    /// Surface recréée : les rectangles d'icône sont à renvoyer à la prochaine `configure`.
    pub replay_icons: bool,
    /// Région d'entrée demandée (pixels physiques locaux) ; `None` : toute la surface.
    pub input_region: Option<Vec<dockcraft_core::PxRect>>,
    pub layer: LayerSurface,
    pub surface: WlSurface,
    pub edge: Edge,
    /// Distance au bord d'ancrage (logique).
    pub margin: i32,
    /// Taille demandée (logique).
    pub requested: (i32, i32),
    /// Dernier rectangle reçu par `place_window` (physique, absolu).
    pub placed: Option<dockcraft_core::PxRect>,
    /// Dernière taille confirmée par le compositeur (`None` tant que le 1er `configure` n'est pas arrivé).
    pub configured: Option<(i32, i32)>,
    /// Épaisseur à réserver (physique, depuis le bord de la sortie) ; `None` : rien de réservé.
    pub reserve: Option<u32>,
    pub output: Option<WlOutput>,
    /// Échelle effective du dock : fractionnaire si `wp_fractional_scale_v1` l'a annoncée, sinon entière.
    pub scale: f32,
    /// `true` dès qu'un `preferred_scale` est reçu : le buffer reste à l'échelle 1 et `viewport` fixe la taille logique.
    pub fractional: bool,
    pub viewport: Option<WpViewport>,
    /// Garde l'objet vivant (sa destruction annulerait les `preferred_scale`).
    pub frac_obj: Option<WpFractionalScaleV1>,
    pub keyboard: HostKeyboard,
    /// Bande exacte de la barre au repos (logique, relative à la surface) pour le masquage intelligent.
    pub dodge_rect: Option<Rect>,
}

impl Dock {
    /// Clé de la surface actuelle (routage des événements) : le pointeur `wl_surface`.
    pub fn key(&self) -> u64 {
        self.surface.id().as_ptr() as usize as u64
    }
    pub fn size(&self) -> (i32, i32) {
        self.configured.filter(|s| s.0 > 0 && s.1 > 0).unwrap_or(self.requested)
    }
    pub fn zone(&self) -> i32 {
        self.reserve.map_or(0, |t| layout::exclusive_zone(t, self.scale, self.margin))
    }
}

impl Shared {
    /// Pose le curseur voulu par la surface sous le pointeur. À rappeler à chaque `enter` : le compositeur oublie le
    /// curseur du client dès que le pointeur sort.
    pub fn apply_cursor(&self, conn: &Connection) {
        let (Some(key), Some(p)) = (self.pointer_on, self.themed.as_ref()) else { return };
        let res = match self.cursors.get(&key).copied().unwrap_or_default() {
            HostCursor::Icon(i) => p.set_cursor(conn, i),
            HostCursor::Hidden => p.hide_cursor(),
        };
        if let Err(e) = res {
            tracing::debug!("curseur non appliqué : {e}");
        }
    }

    /// Clé de la surface du dock, si elle existe.
    pub fn dock_key(&self) -> Option<u64> {
        self.dock.as_ref().map(Dock::key)
    }

    /// `true` si `key` désigne le dock ou une surface secondaire.
    pub fn is_ours(&self, key: u64) -> bool {
        self.dock_key() == Some(key) || self.secondary.iter().any(|s| s.key == key)
    }

    /// Destinataire des événements de la surface `key` (dock ou secondaire).
    pub fn sink_of(&self, key: u64) -> Option<HostSink> {
        if self.dock_key() == Some(key) { self.host.clone() } else { self.secondary.iter().find(|s| s.key == key).map(|s| s.sink.clone()) }
    }

    /// Sortie du dock : celle où le compositeur l'a placé, sinon la première connue.
    pub fn dock_output(&self) -> Option<&OutputRec> {
        let dock = self.dock.as_ref()?;
        dock.output.as_ref().and_then(|o| self.outputs.iter().find(|r| &r.wl == o)).or_else(|| self.outputs.first())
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
        .map(|t| {
            let cover = (t.current.maximized || t.current.fullscreen)
                .then(|| choose_cover(&t.current.outputs, &sh.outputs.iter().map(|o| (o.wl.clone(), o.logical)).collect::<Vec<_>>(), sh.dock_output().map(|o| o.logical)))
                .flatten()
                .map(|r| {
                    // `active_geometry` est en pixels physiques, comme `screen_info` et `window_geometry`.
                    let scale = sh.outputs.iter().find(|o| o.logical == r).map_or(1.0, |o| sh.output_scale(o));
                    let p = layout::to_physical(r, scale);
                    (p.x, p.y, p.w, p.h)
                });
            View { id: t.id, title: t.current.title.clone(), app_id: t.current.app_id.clone(), minimized: t.current.minimized, activated: t.current.activated, cover }
        })
        .collect()
}

/// Rectangle de la sortie qu'une fenêtre maximisée / plein écran recouvre. Wayland n'expose pas la géométrie des autres
/// fenêtres : c'est le seul recouvrement qu'on puisse affirmer avec les protocoles standards. `window_outputs` : sorties où la
/// fenêtre est affichée ; `known` : sorties connues et leur rectangle ; `dock` : rectangle de la sortie du dock, utilisé quand le
/// compositeur n'annonce aucune sortie pour la fenêtre (cas d'un seul écran).
pub fn choose_cover<K: PartialEq>(window_outputs: &[K], known: &[(K, Rect)], dock: Option<Rect>) -> Option<Rect> {
    if window_outputs.is_empty() {
        return dock;
    }
    window_outputs.iter().find_map(|o| known.iter().find(|(k, _)| k == o).map(|(_, r)| *r))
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
    let windows = views.iter().map(|v| compat::window_info(v.id, &v.title, &v.app_id, v.minimized, resolve_app_id(index, &v.app_id))).collect();
    let active = views.iter().find(|v| v.activated);
    let cover = active.and_then(|v| v.cover).map(|(x, y, w, h)| compat::px_from_rect(Rect::new(x, y, w, h)));
    compat::snapshot(windows, active.map(|v| v.id), cover)
}

/// Instantané complet : liste des fenêtres, et recouvrement selon `dockcraft_dock_v1` quand le compositeur le fournit.
pub fn snapshot_of(sh: &Shared, index: &DesktopIndex) -> DesktopSnapshot {
    let mut snap = build_snapshot(&views(sh), index);
    let output = sh.dock_output().map(|o| compat::px_from_rect(layout::to_physical(o.logical, sh.output_scale(o))));
    snap.active_geometry = super::dodge::overlap_geometry(sh.zone.as_ref().and_then(|z| z.obscured), output, snap.active_geometry);
    snap
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_maximized_window_covers_the_output_it_is_on() {
        let (left, right) = (Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 2560, 1440));
        let known = [(1, left), (2, right)];
        assert_eq!(choose_cover(&[2], &known, Some(left)), Some(right), "sa sortie, pas celle du dock");
        assert_eq!(choose_cover(&[1, 2], &known, Some(left)), Some(left), "plusieurs sorties : la première connue");
        assert_eq!(choose_cover(&[9], &known, Some(left)), None, "sortie inconnue : on n'affirme rien");
        assert_eq!(choose_cover::<i32>(&[], &known, Some(left)), Some(left), "aucune sortie annoncée : celle du dock");
        assert_eq!(choose_cover::<i32>(&[], &known, None), None);
    }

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
