//! Hôte de rendu **egui + wgpu** dans les surfaces Wayland du dock, sans eframe/winit : la barre (`wlr-layer-shell`),
//! ses **popups** (`xdg_popup`), l'**overlay** plein écran du lanceur (couche `overlay`, clavier exclusif) et une
//! **fenêtre** `xdg_toplevel` (préférences). Un seul thread de rendu et un seul périphérique GPU pour toutes les surfaces ;
//! chaque surface a son contexte egui.
//!
//! ```ignore
//! let backend = Arc::new(WaylandBackend::connect(index)?);
//! let host = LayerHost::spawn(HostOptions::default(), move |ctx, frame| { /* dessiner le dock */ })?;
//! let win = host.native_window_id();            // NativeWindowId pour le trait DesktopBackend
//! backend.setup_dock_window(win, DockPosition::Bottom)?;
//! backend.place_window(win, rect)?;             // taille + distance au bord ; le rendu suit la `configure`
//!
//! // Menu contextuel ancré à une icône (rectangle en points du dock) ; `grab` : un clic dehors le ferme.
//! let popup = host.open_popup(PopupOptions { anchor_rect: (x, y, w, h), size: (180, 120), grab: true, on_close: None },
//!                             |ctx, frame| { /* dessiner le menu */ })?;
//! // Lanceur : overlay plein écran avec clavier exclusif (Échap compris) ; à vous de le fermer.
//! let launcher = host.open_overlay(OverlayOptions::default(), |ctx, _| { /* … ctx.input(|i| i.key_pressed(Key::Escape)) */ })?;
//! launcher.close();
//! ```
//! Chaque surface attend sa 1re `configure` avant de créer sa surface wgpu (attacher un buffer avant est une erreur de
//! protocole), puis ne redessine que sur événement (pointeur, clavier, `configure`, `request_repaint`) ou à l'échéance
//! demandée par egui.

mod keys;
mod render;

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Sender},
    },
    thread::JoinHandle,
    time::Duration,
};

pub use dockcraft_platform::wayland::{HostKeyboard, PopupSpec, ToplevelSpec};
use dockcraft_platform::{
    NativeWindowId,
    wayland::{HostEvent, host_events, host_handles, open_overlay, open_popup, open_toplevel, set_host_keyboard},
};

use render::{Init, UiFn};

#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error(transparent)]
    Backend(#[from] dockcraft_platform::BackendError),
    #[error("initialisation GPU: {0}")]
    Gpu(String),
    #[error("le thread de rendu s'est arrêté")]
    Stopped,
}

/// Rappel appelé depuis le thread de rendu quand une surface secondaire est fermée (par l'application, par un clic hors
/// d'un popup avec `grab`, par le compositeur…). Ne pas y bloquer.
pub type CloseFn = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, Clone, Default)]
pub struct HostOptions {
    /// Nom de la sortie (`wl_output.name`, ex. `DP-1`) ; `None` = choix du compositeur.
    /// Une layer-surface ne change pas de sortie après création : pour en changer, recréer l'hôte.
    pub output: Option<String>,
    /// Focus clavier du dock. Défaut : [`HostKeyboard::None`] — le dock ne vole pas le focus, mais le compositeur ne lui
    /// envoie alors aucun modificateur (Ctrl/Maj/Alt restent à `NONE` dans egui). `OnDemand` : focus au clic.
    pub keyboard: HostKeyboard,
}

/// Popup ancré à un rectangle de la barre : menu contextuel, pile de dossier, aperçu de fenêtre…
#[derive(Clone, Default)]
pub struct PopupOptions {
    /// `(x, y, largeur, hauteur)` de l'élément ancre, en points egui **du dock** (origine = coin haut-gauche de la barre).
    pub anchor_rect: (i32, i32, u32, u32),
    /// Taille demandée du popup, en points.
    pub size: (u32, u32),
    /// `true` : `xdg_popup.grab` — un clic hors du popup le ferme. Exige un clic préalable sur le dock (numéro de série) ;
    /// le dock n'a pas besoin du focus clavier. `false` : le popup reste jusqu'à [`SurfaceHandle::close`].
    pub grab: bool,
    pub on_close: Option<CloseFn>,
}

/// Overlay plein écran (lanceur) : couche `overlay`, ancré aux 4 bords, clavier **exclusif**.
#[derive(Clone, Default)]
pub struct OverlayOptions {
    /// Sortie voulue ; `None` = celle du dock.
    pub output: Option<String>,
    pub on_close: Option<CloseFn>,
}

/// Fenêtre `xdg_toplevel` classique (préférences).
#[derive(Clone)]
pub struct ToplevelOptions {
    pub title: String,
    /// `dockcraft` par défaut : les `app_id` commençant par `dockcraft` sont exclus des snapshots de fenêtres.
    pub app_id: String,
    pub size: (u32, u32),
    pub on_close: Option<CloseFn>,
}

impl Default for ToplevelOptions {
    fn default() -> Self {
        Self { title: "DockCraft".into(), app_id: "dockcraft".into(), size: (640, 480), on_close: None }
    }
}

/// Informations de la frame en cours, passées au callback d'interface.
#[derive(Debug, Clone, Copy)]
pub struct FrameInfo {
    /// Taille de la surface en points egui (= pixels logiques Wayland).
    pub size_points: egui::Vec2,
    pub pixels_per_point: f32,
}

pub(crate) enum Msg {
    /// Un événement du backend est disponible.
    Wake,
    /// egui (ou l'application) demande un redessin de la surface `.0` dans `.1`.
    Repaint(u64, Duration),
    /// Une surface secondaire à gérer.
    Open(Box<Init>),
    /// Fermeture demandée par l'application.
    Close(u64),
    Stop,
}

pub struct LayerHost {
    native_id: NativeWindowId,
    tx: Sender<Msg>,
    thread: Option<JoinHandle<()>>,
}

/// Poignée d'une surface secondaire. Clonable ; **ne ferme pas à la destruction** (appeler [`close`](Self::close)).
#[derive(Clone)]
pub struct SurfaceHandle {
    key: u64,
    tx: Sender<Msg>,
    open: Arc<AtomicBool>,
}

impl SurfaceHandle {
    /// Identifiant natif de la surface (utile pour les traces et les tests).
    pub fn native_window_id(&self) -> NativeWindowId {
        self.key
    }

    /// `false` dès que la surface est détruite (fermée par vous, par le compositeur ou sur erreur de rendu).
    pub fn is_open(&self) -> bool {
        self.open.load(Ordering::SeqCst)
    }

    /// Demande un redessin (depuis n'importe quel thread).
    pub fn request_repaint(&self) {
        let _ = self.tx.send(Msg::Repaint(self.key, Duration::ZERO));
    }

    /// Ferme et détruit la surface (asynchrone : [`is_open`](Self::is_open) passe à `false` une fois fait). Sans effet si
    /// elle est déjà fermée.
    pub fn close(&self) {
        let _ = self.tx.send(Msg::Close(self.key));
    }
}

impl LayerHost {
    /// Crée la surface layer-shell (via le backend, qui doit être connecté) et lance le thread de rendu.
    pub fn spawn<F>(opts: HostOptions, ui: F) -> Result<Self, HostError>
    where
        F: FnMut(&egui::Context, &FrameInfo) + Send + 'static,
    {
        let handles = host_handles(opts.output.as_deref())?;
        let native_id = handles.native_window_id();
        set_host_keyboard(opts.keyboard)?;
        // Les pointeurs ne sont pas `Send` ; ils restent valides tant que le backend vit.
        let (display, surface) = (handles.display.as_ptr() as usize, handles.surface.as_ptr() as usize);

        let (tx, rx) = mpsc::channel::<Msg>();
        let (tx_host, rx_host) = mpsc::channel::<HostEvent>();
        let wake_tx = tx.clone();
        host_events(
            tx_host,
            Arc::new(move || {
                let _ = wake_tx.send(Msg::Wake);
            }),
        )?;

        let first = Init { key: native_id, display, surface, rx_host, ui: Box::new(ui), open: Arc::new(AtomicBool::new(true)), on_close: None, main: true };
        let tx_self = tx.clone();
        let thread = std::thread::Builder::new()
            .name("dockcraft-layer-host".into())
            .spawn(move || {
                if let Err(e) = render::run(rx, tx_self, first) {
                    tracing::error!("hôte layer-shell arrêté: {e}");
                }
            })
            .map_err(|e| HostError::Gpu(e.to_string()))?;
        Ok(Self { native_id, tx, thread: Some(thread) })
    }

    /// Identifiant à passer à `setup_dock_window`, `place_window`, `reserve_space`, `set_input_region`…
    pub fn native_window_id(&self) -> NativeWindowId {
        self.native_id
    }

    /// Demande un redessin du dock (utilisable depuis n'importe quel thread).
    pub fn request_repaint(&self) {
        let _ = self.tx.send(Msg::Repaint(self.native_id, Duration::ZERO));
    }

    /// Ouvre un popup ancré à un rectangle de la barre (menu contextuel, pile, aperçu).
    /// Placement : du côté opposé au bord d'ancrage du dock, avec ajustement glissement + retournement (reste dans l'écran).
    /// Les clics et le survol arrivent à son propre contexte egui, en points locaux au popup.
    pub fn open_popup<F>(&self, opts: PopupOptions, ui: F) -> Result<SurfaceHandle, HostError>
    where
        F: FnMut(&egui::Context, &FrameInfo) + Send + 'static,
    {
        let spec = PopupSpec { anchor_rect: opts.anchor_rect, size: opts.size, grab: opts.grab };
        self.open_with(opts.on_close, Box::new(ui), |tx, wake| open_popup(spec, tx, wake))
    }

    /// Ouvre l'overlay plein écran du lanceur : clavier exclusif, donc les touches et `Échap` arrivent à egui
    /// (`Event::Key`, `Event::Text`) tant qu'il est ouvert. Il se ferme par [`SurfaceHandle::close`] (la surface est
    /// détruite et le focus clavier rendu) : à l'application d'agir sur `Échap`.
    pub fn open_overlay<F>(&self, opts: OverlayOptions, ui: F) -> Result<SurfaceHandle, HostError>
    where
        F: FnMut(&egui::Context, &FrameInfo) + Send + 'static,
    {
        let output = opts.output;
        self.open_with(opts.on_close, Box::new(ui), move |tx, wake| open_overlay(output.as_deref(), tx, wake))
    }

    /// Ouvre une fenêtre `xdg_toplevel` classique (`app_id` = `dockcraft` par défaut, donc hors des snapshots).
    pub fn open_toplevel<F>(&self, opts: ToplevelOptions, ui: F) -> Result<SurfaceHandle, HostError>
    where
        F: FnMut(&egui::Context, &FrameInfo) + Send + 'static,
    {
        let spec = ToplevelSpec { title: opts.title, app_id: opts.app_id, size: opts.size };
        self.open_with(opts.on_close, Box::new(ui), move |tx, wake| open_toplevel(&spec, tx, wake))
    }

    fn open_with(
        &self,
        on_close: Option<CloseFn>,
        ui: UiFn,
        open: impl FnOnce(Sender<HostEvent>, dockcraft_platform::WakeFn) -> Result<dockcraft_platform::wayland::WaylandHostHandles, dockcraft_platform::BackendError>,
    ) -> Result<SurfaceHandle, HostError> {
        let (tx_host, rx_host) = mpsc::channel::<HostEvent>();
        let wake_tx = self.tx.clone();
        let handles = open(
            tx_host,
            Arc::new(move || {
                let _ = wake_tx.send(Msg::Wake);
            }),
        )?;
        let key = handles.native_window_id();
        let open_flag = Arc::new(AtomicBool::new(true));
        let init = Init { key, display: handles.display.as_ptr() as usize, surface: handles.surface.as_ptr() as usize, rx_host, ui, open: open_flag.clone(), on_close, main: false };
        self.tx.send(Msg::Open(Box::new(init))).map_err(|_| HostError::Stopped)?;
        Ok(SurfaceHandle { key, tx: self.tx.clone(), open: open_flag })
    }

    /// Arrête le rendu (ferme aussi les surfaces secondaires) et attend la fin du thread.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        let _ = self.tx.send(Msg::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for LayerHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}
