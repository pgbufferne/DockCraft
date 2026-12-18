//! Session Wayland : le Dock est dessiné par `dockcraft-layer-host` (egui + wgpu dans une surface `wlr-layer-shell`).
//!
//! `dockcraft-ui` ne connaît pas l'hôte : ce module relie `HostedDock` (image par image) et `LayerHost` (thread de rendu),
//! et exécute les `SurfaceCommand` du Dock avec les surfaces secondaires de l'hôte : popups (menu, pile, aperçu), overlay
//! (lanceur) et fenêtre `xdg_toplevel` (préférences).

use std::{
    collections::HashMap,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
};

use anyhow::{Context, Result};
use dockcraft_layer_host::{CloseFn, HostOptions, LayerHost, OverlayOptions, PopupOptions, SurfaceHandle, ToplevelOptions};
use dockcraft_ui::{HostEvent, HostEvents, HostSurfaceSupport, HostedDock, RunArgs, SurfaceCommand, SurfaceKind, SurfaceLink, SurfaceRenderer, SurfaceRequest};

/// Ce que le thread principal attend : l'arrêt du Dock ou une demande de surface.
enum Msg {
    Quit,
    Surface(SurfaceCommand),
}

/// Surfaces secondaires ouvertes chez l'hôte, une par genre.
struct Surfaces {
    events: HostEvents,
    renderer: SurfaceRenderer,
    open: HashMap<SurfaceKind, SurfaceHandle>,
    /// Génération de chaque genre, incrémentée à chaque ouverture et fermeture : la fermeture annoncée par une surface
    /// déjà remplacée (ou fermée par le Dock) est ignorée, elle n'effacerait que l'état de la nouvelle.
    generations: HashMap<SurfaceKind, Arc<AtomicU64>>,
}

impl Surfaces {
    fn new(events: HostEvents, renderer: SurfaceRenderer) -> Self {
        Self { events, renderer, open: HashMap::new(), generations: HashMap::new() }
    }

    fn apply(&mut self, host: &LayerHost, command: SurfaceCommand) {
        match command {
            SurfaceCommand::Close(kind) => self.close(kind),
            SurfaceCommand::Open(request) => self.open(host, request),
        }
    }

    fn generation(&mut self, kind: SurfaceKind) -> Arc<AtomicU64> {
        Arc::clone(self.generations.entry(kind).or_default())
    }

    fn close(&mut self, kind: SurfaceKind) {
        self.generation(kind).fetch_add(1, Ordering::SeqCst);
        if let Some(handle) = self.open.remove(&kind) {
            handle.close();
        }
    }

    fn open(&mut self, host: &LayerHost, request: SurfaceRequest) {
        let kind = request.kind();
        self.close(kind); // « rouvrir un genre déjà ouvert le remplace »
        let generation = self.generation(kind);
        let expected = generation.load(Ordering::SeqCst);
        let events = self.events.clone();
        let on_close: CloseFn = Arc::new(move || {
            if generation.load(Ordering::SeqCst) == expected {
                events.send(HostEvent::SurfaceClosed(kind));
            }
        });
        let mut draw = self.renderer.ui_fn(kind);
        let opened = match request {
            SurfaceRequest::Popup(p) => {
                let anchor_rect = (p.anchor.min.x.round() as i32, p.anchor.min.y.round() as i32, p.anchor.width().round().max(1.0) as u32, p.anchor.height().round().max(1.0) as u32);
                let size = (p.size.x.round().max(1.0) as u32, p.size.y.round().max(1.0) as u32);
                host.open_popup(PopupOptions { anchor_rect, size, grab: p.grab, on_close: Some(on_close) }, move |ctx, frame| draw(ctx, frame.size_points, frame.pixels_per_point))
            }
            SurfaceRequest::Launcher(l) => {
                host.open_overlay(OverlayOptions { output: l.output, on_close: Some(on_close) }, move |ctx, frame| draw(ctx, frame.size_points, frame.pixels_per_point))
            }
            SurfaceRequest::Preferences(w) => {
                let size = (w.size.x.round().max(1.0) as u32, w.size.y.round().max(1.0) as u32);
                host.open_toplevel(ToplevelOptions { title: w.title, app_id: w.app_id.to_owned(), size, on_close: Some(on_close) }, move |ctx, frame| draw(ctx, frame.size_points, frame.pixels_per_point))
            }
        };
        match opened {
            Ok(handle) => {
                self.open.insert(kind, handle);
            }
            Err(e) => {
                tracing::warn!("ouverture de la surface {kind:?} impossible : {e}");
                self.events.send(HostEvent::SurfaceClosed(kind));
            }
        }
    }
}

pub fn run(args: RunArgs) -> Result<()> {
    let backend = Arc::clone(&args.backend);
    let config = args.config.clone();
    let output = dockcraft_ui::hosted_output(&*backend, &config);

    // L'identifiant natif n'existe qu'après `spawn`, alors que le callback est donné à `spawn` : on le publie ensuite.
    let native = Arc::new(OnceLock::new());
    let (quit_tx, quit_rx) = mpsc::channel::<()>();
    let mut dock = HostedDock::new(args, Arc::clone(&native), quit_tx);
    let SurfaceLink { commands, events, renderer } = dock.connect_surfaces(HostSurfaceSupport { popups: true, overlay: true, windows: true, file_drop: true });

    let host =
        LayerHost::spawn(HostOptions { output, ..Default::default() }, move |ctx, frame| dock.frame(ctx, frame.size_points, frame.pixels_per_point)).context("création de la surface layer-shell")?;
    let id = host.native_window_id();
    let _ = native.set(id);

    // Sans taille, la layer-surface n'a pas de `configure` utilisable : l'hôte ne dessine rien avant ce placement.
    dockcraft_ui::place_hosted(&*backend, &config, id).context("placement initial du Dock")?;
    host.request_repaint();

    // Un seul canal pour l'arrêt et les demandes de surface : le thread principal dort tant que rien ne se passe.
    // Quand le thread de rendu s'arrête, le callback (donc le Dock, ses émetteurs `quit` et `commands`) est détruit :
    // les deux relais se terminent et `recv` échoue.
    let (tx, rx) = mpsc::channel::<Msg>();
    let quit_forward = tx.clone();
    thread::spawn(move || {
        let _ = quit_rx.recv();
        let _ = quit_forward.send(Msg::Quit);
    });
    thread::spawn(move || {
        while let Ok(command) = commands.recv() {
            if tx.send(Msg::Surface(command)).is_err() {
                break;
            }
        }
    });

    let mut surfaces = Surfaces::new(events, renderer);
    while let Ok(msg) = rx.recv() {
        match msg {
            Msg::Quit => break,
            Msg::Surface(command) => surfaces.apply(&host, command),
        }
    }
    drop(surfaces);
    host.stop();
    Ok(())
}
