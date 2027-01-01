//! Hôte de rendu **egui + wgpu** dans les surfaces Wayland du dock, sans eframe/winit : la barre (`wlr-layer-shell`),
//! ses **popups** (`xdg_popup`, en cascade pour les sous-menus), l'**overlay** du lanceur (couche `overlay`, clavier
//! exclusif) et une **fenêtre** `xdg_toplevel` (préférences). Un seul thread de rendu, un seul périphérique GPU, une seule
//! `egui::Context` et un seul `Renderer` pour toutes les surfaces.
//!
//! Seul le dock est créé par l'appelant. Les autres surfaces naissent des **viewports immédiats** d'egui, comme sous eframe
//! (X11, Windows) : l'interface appelle `Context::show_viewport_immediate` et l'hôte lui donne la surface Wayland qui
//! convient à son `ViewportBuilder` (menu, pile, aperçu → popup ; lanceur → overlay ; préférences → fenêtre). L'interface
//! n'a donc rien de propre à Wayland.
//!
//! ```ignore
//! let backend = Arc::new(WaylandBackend::connect(index)?);
//! let host = LayerHost::spawn(HostOptions::default(), move |ctx, frame| { /* dessiner le dock */ })?;
//! let win = host.native_window_id();            // NativeWindowId pour le trait DesktopBackend
//! backend.setup_dock_window(win, DockPosition::Bottom)?;
//! backend.place_window(win, rect)?;             // taille + distance au bord ; le rendu suit la `configure`
//! ```
//! Chaque surface attend sa 1re `configure` avant de créer sa surface wgpu (attacher un buffer avant est une erreur de
//! protocole), puis ne redessine que sur événement (pointeur, clavier, `configure`, `request_repaint`) ou à l'échéance
//! demandée par egui.
//!
//! Si le compositeur retire la surface du dock (sortie débranchée), l'hôte la recrée sur une sortie restante ou attend
//! qu'il en revienne une. Si la connexion est perdue ou le GPU en échec, le thread s'arrête : voir [`LayerHost::wait`].

mod keys;
mod render;

use std::{
    sync::mpsc::{self, Sender},
    thread::JoinHandle,
    time::Duration,
};

pub use dockcraft_platform::wayland::HostKeyboard;
use dockcraft_platform::{
    NativeWindowId,
    wayland::{HostEvent, host_events, host_handles, set_host_keyboard},
};

use render::Init;

#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error(transparent)]
    Backend(#[from] dockcraft_platform::BackendError),
    #[error("erreur GPU: {0}")]
    Gpu(String),
    #[error("connexion au compositeur perdue")]
    Disconnected,
    #[error("le thread de rendu a paniqué")]
    Panicked,
}

/// API graphique sur laquelle wgpu s'appuie (le moteur reste egui-wgpu dans tous les cas).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GpuApi {
    /// Vulkan, puis OpenGL ES en repli.
    #[default]
    Auto,
    /// Vulkan d'abord (OpenGL ES en repli).
    Vulkan,
    /// OpenGL ES (EGL) d'abord, Vulkan en repli. Une surface secondaire (popup, overlay, fenêtre) s'y ouvre bien plus vite
    /// qu'avec une swapchain Vulkan de Mesa, au prix d'environ 28 Mio de RSS (libEGL + pilote GL).
    Gl,
}

#[derive(Debug, Clone, Default)]
pub struct HostOptions {
    /// API graphique préférée ; `DOCKCRAFT_WGPU_BACKEND=vulkan|gl` l'impose (diagnostic).
    pub gpu_api: GpuApi,
    /// Nom de la sortie (`wl_output.name`, ex. `DP-1`) ; `None` = choix du compositeur.
    /// Une layer-surface ne change pas de sortie après création : pour en changer, recréer l'hôte.
    pub output: Option<String>,
    /// Focus clavier du dock. Défaut : [`HostKeyboard::None`] — le dock ne vole pas le focus, mais le compositeur ne lui
    /// envoie alors aucun modificateur (Ctrl/Maj/Alt restent à `NONE` dans egui). `OnDemand` : focus au clic.
    pub keyboard: HostKeyboard,
}

/// Informations de la frame en cours, passées au callback d'interface du dock.
#[derive(Debug, Clone, Copy)]
pub struct FrameInfo {
    /// Taille de la surface en points egui (= pixels logiques Wayland).
    pub size_points: egui::Vec2,
    pub pixels_per_point: f32,
}

pub(crate) enum Msg {
    /// Un événement du backend est disponible.
    Wake,
    /// egui demande un redessin du viewport `.0` dans `.1`.
    Repaint(egui::ViewportId, Duration),
    /// Erreur irrécupérable signalée hors du thread de rendu (périphérique GPU perdu).
    Fatal(String),
    Stop,
}

pub struct LayerHost {
    native_id: NativeWindowId,
    tx: Sender<Msg>,
    thread: Option<JoinHandle<Result<(), HostError>>>,
}

impl LayerHost {
    /// Crée la surface layer-shell du dock (via le backend, qui doit être connecté) et lance le thread de rendu.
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
            std::sync::Arc::new(move || {
                let _ = wake_tx.send(Msg::Wake);
            }),
        )?;

        let first = Init { key: native_id, display, surface, output: opts.output, rx_host, ui: Box::new(ui) };
        let tx_self = tx.clone();
        let gpu_api = opts.gpu_api;
        let thread = std::thread::Builder::new()
            .name("dockcraft-layer-host".into())
            .spawn(move || render::run(rx, tx_self, first, gpu_api).inspect_err(|e| tracing::error!("hôte layer-shell arrêté: {e}")))
            .map_err(|e| HostError::Gpu(e.to_string()))?;
        Ok(Self { native_id, tx, thread: Some(thread) })
    }

    /// Identifiant à passer à `setup_dock_window`, `place_window`, `reserve_space`, `set_input_region`…
    pub fn native_window_id(&self) -> NativeWindowId {
        self.native_id
    }

    /// Demande un redessin du dock (utilisable depuis n'importe quel thread).
    pub fn request_repaint(&self) {
        let _ = self.tx.send(Msg::Repaint(egui::ViewportId::ROOT, Duration::ZERO));
    }

    /// Arrête le rendu (ferme aussi les surfaces secondaires) et attend la fin du thread.
    pub fn stop(mut self) {
        let _ = self.shutdown();
    }

    /// Attend que le rendu s'arrête **de lui-même** et en donne la cause : connexion au compositeur perdue, erreur GPU
    /// fatale ou panique. À appeler quand le callback d'interface a été libéré ; pour arrêter l'hôte, voir [`Self::stop`].
    pub fn wait(mut self) -> Result<(), HostError> {
        self.join()
    }

    fn join(&mut self) -> Result<(), HostError> {
        self.thread.take().map_or(Ok(()), |t| t.join().unwrap_or(Err(HostError::Panicked)))
    }

    fn shutdown(&mut self) -> Result<(), HostError> {
        let _ = self.tx.send(Msg::Stop);
        self.join()
    }
}

impl Drop for LayerHost {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
