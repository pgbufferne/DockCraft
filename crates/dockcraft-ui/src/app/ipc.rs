//! Serveur IPC : commandes JSON-RPC (ligne de commande, MCP) transmises à la boucle de l'interface.

use std::sync::{Arc, Mutex, mpsc};

use dockcraft_core::{
    AppCatalog, DockModel,
    ipc::{Command, Handler, RpcError},
};
use dockcraft_platform::AppIndex;
use serde_json::{Value, json};

use crate::settings_ui::Tab;

pub(super) struct IpcHandler {
    pub(super) model: Arc<Mutex<DockModel>>,
    pub(super) index: Arc<AppIndex>,
    pub(super) tx: Mutex<mpsc::Sender<Command>>,
    pub(super) ctx: egui::Context,
    /// Géométrie et écrans, mis à jour par l'UI : sortie de `dockcraft --state` pour le diagnostic.
    pub(super) diag: Arc<Mutex<Value>>,
}

impl IpcHandler {
    fn state(&self) -> Value {
        let m = self.model.lock().unwrap_or_else(|e| e.into_inner());
        json!({
            "pinned": m.pinned,
            "active": m.active.map(|w| w.0),
            "badges": m.badges,
            "windows": m.windows.iter().map(|w| json!({"id": w.id.0, "title": w.title, "app_id": w.app_id, "minimized": w.minimized})).collect::<Vec<_>>(),
            "display": self.diag.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            "background_apps": m.background_apps,
        })
    }
}

impl Handler for IpcHandler {
    fn handle(&self, cmd: Command) -> Result<Value, RpcError> {
        match &cmd {
            Command::State => return Ok(self.state()),
            Command::Pin { app } if !self.index.is_installed(app) => return Err(RpcError::invalid_params(format!("application introuvable: {app}"))),
            Command::Prefs { tab: Some(t) } if Tab::from_name(t).is_none() => return Err(RpcError::invalid_params("onglet inconnu (appearance, position, windows, advanced)")),
            _ => {}
        }
        self.tx.lock().map_err(|_| RpcError::internal("verrou empoisonné"))?.send(cmd).map_err(|_| RpcError::internal("le Dock se ferme"))?;
        self.ctx.request_repaint(); // réveille la boucle UI
        Ok(json!({ "ok": true }))
    }
}
