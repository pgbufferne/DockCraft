//! Session Wayland : le Dock est dessiné par `dockcraft-layer-host` (egui + wgpu dans une surface `wlr-layer-shell`).
//!
//! `dockcraft-ui` ne connaît pas l'hôte : ce module relie `HostedDock` (image par image) et `LayerHost` (thread de rendu).

use std::sync::{Arc, OnceLock, mpsc};

use anyhow::{Context, Result};
use dockcraft_core::config::RenderBackend;
use dockcraft_layer_host::{GpuApi, HostOptions, LayerHost};
use dockcraft_ui::{HostedDock, RunArgs};

pub fn run(args: RunArgs) -> Result<()> {
    let backend = Arc::clone(&args.backend);
    let config = args.config.clone();
    let output = dockcraft_ui::hosted_output(&*backend, &config);

    // L'identifiant natif n'existe qu'après `spawn`, alors que le callback est donné à `spawn` : on le publie ensuite.
    let native = Arc::new(OnceLock::new());
    let (quit_tx, quit_rx) = mpsc::channel::<()>();
    let mut dock = HostedDock::new(args, Arc::clone(&native), quit_tx);

    // Sous Wayland le moteur est toujours egui-wgpu ; `render.backend` choisit l'API graphique de wgpu : « glow » (léger,
    // OpenGL) → OpenGL ES, « wgpu » → Vulkan. Une surface secondaire s'ouvre bien plus vite en OpenGL (Mesa).
    let gpu_api = match config.render.backend {
        RenderBackend::Glow => GpuApi::Gl,
        RenderBackend::Wgpu => GpuApi::Vulkan,
        #[allow(unreachable_patterns)]
        _ => GpuApi::Auto,
    };
    tracing::info!("hôte layer-shell : API graphique {gpu_api:?} (render.backend = {})", config.render.backend.name());
    let host = LayerHost::spawn(HostOptions { output, gpu_api, ..Default::default() }, move |ctx, frame| dock.frame(ctx, frame.size_points, frame.pixels_per_point))
        .context("création de la surface layer-shell")?;
    let id = host.native_window_id();
    let _ = native.set(id);

    // Sans taille, la layer-surface n'a pas de `configure` utilisable : l'hôte ne dessine rien avant ce placement.
    dockcraft_ui::place_hosted(&*backend, &config, id).context("placement initial du Dock")?;
    host.request_repaint();

    // Bloque jusqu'à `dockcraft --quit` / « Quitter », ou jusqu'à l'arrêt du thread de rendu (le callback, et avec lui
    // tous les émetteurs, est alors détruit : `recv` échoue). Dans ce second cas c'est une panne : code de sortie non nul.
    // La fin du processus ferme le socket IPC ; le fichier orphelin est remplacé au lancement suivant.
    if quit_rx.recv().is_ok() {
        host.stop();
        return Ok(());
    }
    host.wait().context("rendu du Dock interrompu")
}
