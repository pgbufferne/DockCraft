//! Création de l'application : état initial, abonnements aux événements et serveur IPC.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, atomic::AtomicBool, mpsc},
    time::Instant,
};

use dockcraft_core::{ConfigStore, DockLayout, DockModel, PxRect};
use dockcraft_platform::{WakeFn, ipc_transport};
use egui::Vec2;
use serde_json::Value;

use crate::{icons::IconLoader, visibility::Visibility};

use super::{DockApp, HostSurfaceSupport, RunArgs, ipc::IpcHandler, metrics::Metrics};

impl DockApp {
    /// `ctx` : contexte egui du pilote (eframe ou hôte layer-shell) ; `quit_tx` : `Some` si le pilote est un hôte externe.
    pub(super) fn new(ctx: egui::Context, args: RunArgs, quit_tx: Option<mpsc::Sender<()>>) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let RunArgs { config_path, config, backend, index, socket_path } = args;
        let model = Arc::new(Mutex::new(DockModel::new(&config)));
        let (folder_pick_tx, folder_pick_rx) = mpsc::channel();
        let wake: WakeFn = {
            let ctx = ctx.clone();
            Arc::new(move || ctx.request_repaint())
        };

        // Événements du bureau (fenêtres ouvertes, fenêtre active, écrans).
        let (btx, backend_rx) = mpsc::channel();
        backend.start_event_stream(btx, Arc::clone(&wake))?;

        // Synchronisation bidirectionnelle de config.toml : sauvegarde différée + surveillance du fichier.
        let (cfg_tx, cfg_rx) = mpsc::channel();
        let store = match ConfigStore::start(config_path.clone(), config.clone(), cfg_tx, Arc::clone(&wake)) {
            Ok(s) => Some(s),
            Err(e) => {
                tracing::warn!("rechargement à chaud de config.toml désactivé: {e}");
                None
            }
        };

        // Commandes IPC (CLI / agents MCP).
        let diag = Arc::new(Mutex::new(Value::Null));
        let (ctx_tx, cmd_rx) = mpsc::channel();
        if let Some(path) = &socket_path {
            let handler = Arc::new(IpcHandler { model: Arc::clone(&model), index: Arc::clone(&index), tx: Mutex::new(ctx_tx), ctx: ctx.clone(), diag: Arc::clone(&diag) });
            // Socket Unix ou named pipe selon la plateforme : même appel (`dockcraft_platform::ipc_transport`).
            match ipc_transport::serve(path, handler) {
                Ok(_) => tracing::info!("IPC à l'écoute sur {}", path.display()),
                // Une autre instance répond déjà : on s'arrête (le message est celui de `serve`).
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => return Err(e.into()),
                // Tout autre échec (dossier d'exécution absent, droits…) prive seulement le Dock de sa CLI / de MCP.
                Err(e) => tracing::warn!("IPC indisponible sur {} : {e} (le Dock démarre sans)", path.display()),
            }
        }

        let icons = IconLoader::new(&ctx, Arc::clone(&backend));
        let can_position = backend.capabilities().positioning;
        Ok(Self {
            metrics: Metrics::new(&config),
            cfg: config,
            cfg_path: config_path,
            store,
            cfg_rx,
            config_error: None,
            socket_path,
            backend,
            index,
            model,
            backend_rx,
            cmd_rx,
            folder_pick_tx,
            folder_pick_rx,
            icons,
            layout: DockLayout::default(),
            layout_dirty: true,
            launcher: None,
            launcher_closed_at: None,
            menu: None,
            stack_popup: None,
            preview_popup: None,
            ignore_next_stack_click: false,
            trash_refresh: Arc::new(AtomicBool::new(false)),
            prefs: None,
            monitor: PxRect::default(),
            screen: None,
            wanted_rect: None,
            win_geom: None,
            geom_polls: 0,
            can_position,
            last_geom_poll: Instant::now(),
            reasserts: 0,
            content: Vec2::ZERO,
            diag,
            native: None,
            need_place: true,
            placed_ppp: 0.0,
            last_region: None,
            visibility: Visibility::default(),
            active_rect: None,
            strip_extent: (0.0, 0.0),
            intensity: 0.0,
            last_pointer_seen: false,
            last_cursor_main: 0.0,
            scroll_offset: 0.0,
            max_dock_items: None,
            last_tick: Instant::now(),
            hovered: None,
            drag_pinned: None,
            bounce: HashMap::new(),
            quit_tx,
            icon_hints: Vec::new(),
            sent_icon_rects: HashMap::new(),
            last_prefs_spawn: None,
            dock_ctx: ctx,
            surface_tx: None,
            host_rx: None,
            surface_support: HostSurfaceSupport::default(),
            open_surfaces: HashMap::new(),
        })
    }
}
