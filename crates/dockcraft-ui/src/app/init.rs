//! Création de l'application : état initial, abonnements aux événements et serveur IPC.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, atomic::AtomicBool, mpsc},
    time::Instant,
};

use dockcraft_core::{ConfigEvent, ConfigStore, DockLayout, DockModel, PxRect, ipc::Command};
use dockcraft_platform::{BackendEvent, WakeFn, ipc_transport};
use egui::Vec2;
use serde_json::Value;

use crate::{icons::IconLoader, visibility::Visibility};

use super::{DockApp, RunArgs, ipc::IpcHandler, metrics::Metrics};

impl DockApp {
    /// `ctx` : contexte egui du pilote (eframe ou hôte layer-shell) ; `quit_tx` : `Some` si le pilote est un hôte externe.
    pub(super) fn new(ctx: egui::Context, args: RunArgs, quit_tx: Option<mpsc::Sender<()>>) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let model = Arc::new(Mutex::new(DockModel::new(&args.config)));
        let wake: WakeFn = {
            let ctx = ctx.clone();
            Arc::new(move || ctx.request_repaint())
        };

        // Événements du bureau (fenêtres ouvertes, fenêtre active, écrans).
        let (btx, backend_rx) = mpsc::channel();
        args.backend.start_event_stream(btx, Arc::clone(&wake))?;

        let (store, cfg_rx) = start_config_store(&args, &wake);
        let diag = Arc::new(Mutex::new(Value::Null));
        let cmd_rx = serve_ipc(&args, &model, &ctx, &diag)?;

        let links = Links { model, backend_rx, store, cfg_rx, diag, cmd_rx };
        Ok(Self::assemble(&ctx, args, links, quit_tx))
    }

    /// État initial, une fois les abonnements et les serveurs en place.
    fn assemble(ctx: &egui::Context, args: RunArgs, links: Links, quit_tx: Option<mpsc::Sender<()>>) -> Self {
        let RunArgs { config_path, config, backend, index, socket_path } = args;
        let Links { model, backend_rx, store, cfg_rx, diag, cmd_rx } = links;
        let (folder_pick_tx, folder_pick_rx) = mpsc::channel();
        let icons = IconLoader::new(ctx, Arc::clone(&backend));
        let can_position = backend.capabilities().positioning;
        Self {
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
            preview_intent: Default::default(),
            peek: Default::default(),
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
            last_dodge_band: None,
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
        }
    }
}

/// Ce que `new` branche sur l'extérieur avant de construire l'état.
struct Links {
    model: Arc<Mutex<DockModel>>,
    backend_rx: mpsc::Receiver<BackendEvent>,
    store: Option<ConfigStore>,
    cfg_rx: mpsc::Receiver<ConfigEvent>,
    diag: Arc<Mutex<Value>>,
    cmd_rx: mpsc::Receiver<Command>,
}

/// Synchronisation bidirectionnelle de config.toml : sauvegarde différée + surveillance du fichier.
fn start_config_store(args: &RunArgs, wake: &WakeFn) -> (Option<ConfigStore>, mpsc::Receiver<ConfigEvent>) {
    let (cfg_tx, cfg_rx) = mpsc::channel();
    let store = match ConfigStore::start(args.config_path.clone(), args.config.clone(), cfg_tx, Arc::clone(wake)) {
        Ok(s) => Some(s),
        Err(e) => {
            tracing::warn!("rechargement à chaud de config.toml désactivé: {e}");
            None
        }
    };
    (store, cfg_rx)
}

/// Commandes IPC (CLI / agents MCP).
fn serve_ipc(args: &RunArgs, model: &Arc<Mutex<DockModel>>, ctx: &egui::Context, diag: &Arc<Mutex<Value>>) -> std::io::Result<mpsc::Receiver<Command>> {
    let (ctx_tx, cmd_rx) = mpsc::channel();
    if let Some(path) = &args.socket_path {
        let handler = Arc::new(IpcHandler { model: Arc::clone(model), index: Arc::clone(&args.index), tx: Mutex::new(ctx_tx), ctx: ctx.clone(), diag: Arc::clone(diag) });
        // Socket Unix ou named pipe selon la plateforme : même appel (`dockcraft_platform::ipc_transport`).
        match ipc_transport::serve(path, handler) {
            Ok(_) => tracing::info!("IPC à l'écoute sur {}", path.display()),
            // Une autre instance répond déjà : on s'arrête (le message est celui de `serve`).
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => return Err(e),
            // Tout autre échec (dossier d'exécution absent, droits…) prive seulement le Dock de sa CLI / de MCP.
            Err(e) => tracing::warn!("IPC indisponible sur {} : {e} (le Dock démarre sans)", path.display()),
        }
    }
    Ok(cmd_rx)
}
