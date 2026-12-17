//! Hôte de rendu **egui + wgpu** dans la surface `wlr-layer-shell` du backend Wayland, sans eframe/winit.
//!
//! ```ignore
//! let backend = Arc::new(WaylandBackend::connect(index)?);
//! let host = LayerHost::spawn(HostOptions::default(), move |ctx, frame| { /* dessiner le dock */ })?;
//! let win = host.native_window_id();            // NativeWindowId pour le trait DesktopBackend
//! backend.setup_dock_window(win, DockPosition::Bottom)?;
//! backend.place_window(win, rect)?;             // taille + distance au bord ; le rendu suit la `configure`
//! ```
//! Le thread de l'hôte attend la 1re `configure` du compositeur avant de créer la surface wgpu
//! (attacher un buffer avant est une erreur de protocole), puis ne redessine que sur événement
//! (pointeur, `configure`, `request_repaint`) ou à l'échéance demandée par egui.

mod render;

use std::{
    sync::{
        Arc,
        mpsc::{self, Sender},
    },
    thread::JoinHandle,
    time::Duration,
};

pub use dockcraft_platform::wayland::HostKeyboard;
use dockcraft_platform::{
    NativeWindowId,
    wayland::{HostEvent, host_events, host_handles, set_host_keyboard},
};

#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error(transparent)]
    Backend(#[from] dockcraft_platform::BackendError),
    #[error("initialisation GPU: {0}")]
    Gpu(String),
    #[error("le thread de rendu s'est arrêté")]
    Stopped,
}

#[derive(Debug, Clone, Default)]
pub struct HostOptions {
    /// Nom de la sortie (`wl_output.name`, ex. `DP-1`) ; `None` = choix du compositeur.
    /// Une layer-surface ne change pas de sortie après création : pour en changer, recréer l'hôte.
    pub output: Option<String>,
    /// Focus clavier du dock. Défaut : [`HostKeyboard::None`] — le dock ne vole pas le focus, mais le compositeur ne lui
    /// envoie alors aucun modificateur (Ctrl/Maj/Alt restent à `NONE` dans egui). `OnDemand` : focus au clic.
    pub keyboard: HostKeyboard,
}

/// Informations de la frame en cours, passées au callback d'interface.
#[derive(Debug, Clone, Copy)]
pub struct FrameInfo {
    /// Taille de la surface en points egui (= pixels logiques Wayland).
    pub size_points: egui::Vec2,
    pub pixels_per_point: f32,
}

pub(crate) enum Msg {
    /// Un événement du backend est disponible dans `rx_host`.
    Wake,
    /// egui (ou l'application) demande un redessin dans `delay`.
    Repaint(Duration),
    Stop,
}

pub struct LayerHost {
    native_id: NativeWindowId,
    tx: Sender<Msg>,
    thread: Option<JoinHandle<()>>,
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

        let repaint_tx = tx.clone();
        let thread = std::thread::Builder::new()
            .name("dockcraft-layer-host".into())
            .spawn(move || {
                if let Err(e) = render::run(display, surface, rx, rx_host, repaint_tx, ui) {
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

    /// Demande un redessin (utilisable depuis n'importe quel thread).
    pub fn request_repaint(&self) {
        let _ = self.tx.send(Msg::Repaint(Duration::ZERO));
    }

    /// Arrête le rendu et attend la fin du thread.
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
