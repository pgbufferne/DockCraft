//! Contrôle à distance : JSON-RPC 2.0, un message JSON par ligne, sur un socket Unix local.
//!
//! Le même socket parle aussi un sous-ensemble de MCP (`initialize`, `tools/list`,
//! `tools/call`) : un client MCP peut s'y brancher via un pont stdio (`socat - UNIX-CONNECT:…`).
//!
//! Exemple (ce que fait `dockcraft --badge firefox 3`) :
//! ```json
//! {"jsonrpc":"2.0","id":1,"method":"dock.badge","params":{"app":"firefox","count":3}}
//! ```

use std::{
    io::{self, BufRead, Write},
    path::PathBuf,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::normalize_app_id;

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Pin { app: String },
    Unpin { app: String },
    Badge { app: String, count: u32 },
    Bounce { app: String },
    Reload,
    State,
    Quit,
    /// Ouvre la fenêtre de préférences (onglet : `appearance`, `position`, `windows`, `advanced`).
    Prefs { tab: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{message} (code {code})")]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl RpcError {
    pub fn method_not_found(m: &str) -> Self {
        Self { code: -32601, message: format!("méthode inconnue: {m}") }
    }
    pub fn invalid_params(msg: impl Into<String>) -> Self {
        Self { code: -32602, message: msg.into() }
    }
    pub fn internal(msg: impl Into<String>) -> Self {
        Self { code: -32603, message: msg.into() }
    }
}

fn str_param(params: &Value, key: &str) -> Result<String, RpcError> {
    params.get(key).and_then(Value::as_str).map(str::to_owned).ok_or_else(|| RpcError::invalid_params(format!("paramètre texte « {key} » manquant")))
}

impl Command {
    /// Nom de méthode JSON-RPC.
    pub fn method(&self) -> &'static str {
        match self {
            Self::Pin { .. } => "dock.pin",
            Self::Unpin { .. } => "dock.unpin",
            Self::Badge { .. } => "dock.badge",
            Self::Bounce { .. } => "dock.bounce",
            Self::Reload => "dock.reload",
            Self::State => "dock.state",
            Self::Quit => "dock.quit",
            Self::Prefs { .. } => "dock.prefs",
        }
    }

    pub fn params(&self) -> Value {
        match self {
            Self::Pin { app } | Self::Unpin { app } | Self::Bounce { app } => json!({ "app": app }),
            Self::Badge { app, count } => json!({ "app": app, "count": count }),
            Self::Prefs { tab } => json!({ "tab": tab }),
            Self::Reload | Self::State | Self::Quit => json!({}),
        }
    }

    /// Accepte `dock.pin` (JSON-RPC) comme `dock_pin` (nom d'outil MCP).
    pub fn from_rpc(method: &str, params: &Value) -> Result<Self, RpcError> {
        Ok(match method.replace('.', "_").as_str() {
            "dock_pin" => Self::Pin { app: normalize_app_id(&str_param(params, "app")?) },
            "dock_unpin" => Self::Unpin { app: normalize_app_id(&str_param(params, "app")?) },
            "dock_bounce" => Self::Bounce { app: normalize_app_id(&str_param(params, "app")?) },
            "dock_badge" => {
                let count = params.get("count").and_then(Value::as_u64).ok_or_else(|| RpcError::invalid_params("paramètre entier « count » manquant"))?;
                Self::Badge { app: normalize_app_id(&str_param(params, "app")?), count: u32::try_from(count).unwrap_or(u32::MAX) }
            }
            "dock_reload" => Self::Reload,
            "dock_state" => Self::State,
            "dock_quit" => Self::Quit,
            "dock_prefs" => Self::Prefs { tab: params.get("tab").and_then(Value::as_str).map(str::to_owned) },
            _ => return Err(RpcError::method_not_found(method)),
        })
    }
}

/// Descripteurs d'outils MCP (`tools/list`).
pub fn tool_descriptors() -> Value {
    let app = json!({"type":"object","properties":{"app":{"type":"string","description":"Identifiant .desktop (firefox ou firefox.desktop)"}},"required":["app"]});
    json!([
        {"name":"dock_pin","description":"Épingle une application dans le Dock","inputSchema":app},
        {"name":"dock_unpin","description":"Retire une application épinglée","inputSchema":app},
        {"name":"dock_bounce","description":"Fait rebondir l'icône d'une application","inputSchema":app},
        {"name":"dock_badge","description":"Affiche une pastille de notification (0 = retirer)","inputSchema":{"type":"object","properties":{"app":{"type":"string"},"count":{"type":"integer","minimum":0}},"required":["app","count"]}},
        {"name":"dock_reload","description":"Relit config.toml","inputSchema":{"type":"object","properties":{}}},
        {"name":"dock_state","description":"État courant du Dock (épinglées, fenêtres, pastilles)","inputSchema":{"type":"object","properties":{}}},
        {"name":"dock_prefs","description":"Ouvre la fenêtre de préférences","inputSchema":{"type":"object","properties":{"tab":{"type":"string","enum":["appearance","position","windows","advanced"]}}}}
    ])
}

fn ok_response(id: &Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}
fn err_response(id: &Value, e: &RpcError) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":e.code,"message":e.message}})
}

/// Traite une ligne JSON ; `None` pour une notification (pas de réponse).
pub fn dispatch<F>(line: &str, mut handle: F) -> Option<Value>
where
    F: FnMut(Command) -> Result<Value, RpcError>,
{
    let req: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return Some(err_response(&Value::Null, &RpcError { code: -32700, message: format!("JSON invalide: {e}") })),
    };
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or_default();
    let params = req.get("params").cloned().unwrap_or(Value::Null);

    let result: Result<Value, RpcError> = match method {
        "notifications/initialized" | "initialized" => return None,
        "initialize" => Ok(json!({
            "protocolVersion": "2025-06-18",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "dockcraft", "version": env!("CARGO_PKG_VERSION") }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_descriptors() })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
            let args = params.get("arguments").cloned().unwrap_or(Value::Null);
            Command::from_rpc(name, &args).and_then(&mut handle).map(|v| {
                json!({ "content": [{ "type": "text", "text": v.to_string() }], "isError": false })
            })
        }
        other => Command::from_rpc(other, &params).and_then(&mut handle),
    };
    let id = id?;
    Some(match result {
        Ok(v) => ok_response(&id, v),
        Err(e) => err_response(&id, &e),
    })
}

/// Reçoit les commandes ; appelé depuis les threads de connexion (commun à tous les transports).
pub trait Handler: Send + Sync + 'static {
    fn handle(&self, cmd: Command) -> Result<Value, RpcError>;
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("DockCraft ne répond pas sur {path} (est-il lancé ?): {source}")]
    Connect { path: PathBuf, #[source] source: io::Error },
    #[error("erreur d'entrée/sortie: {0}")]
    Io(#[from] io::Error),
    #[error("réponse invalide: {0}")]
    Protocol(String),
    #[error(transparent)]
    Rpc(#[from] RpcError),
}

/// Boucle serveur d'une connexion : une requête JSON par ligne, une réponse par ligne.
/// Indépendante du transport (socket Unix, named pipe…).
pub fn serve_lines<R: BufRead, W: Write, H: Handler>(reader: R, mut writer: W, handler: &H) {
    for line in reader.lines() {
        let Ok(line) = line else { return };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(resp) = dispatch(&line, |cmd| handler.handle(cmd)) {
            if writeln!(writer, "{resp}").is_err() {
                return;
            }
        }
    }
}

/// Interprète la ligne de réponse d'un serveur : `result` en cas de succès, sinon l'erreur RPC.
pub fn parse_reply(line: &str) -> Result<Value, ClientError> {
    let resp: Value = serde_json::from_str(line).map_err(|e| ClientError::Protocol(e.to_string()))?;
    if let Some(err) = resp.get("error") {
        let e: RpcError = serde_json::from_value(err.clone()).map_err(|e| ClientError::Protocol(e.to_string()))?;
        return Err(e.into());
    }
    resp.get("result").cloned().ok_or_else(|| ClientError::Protocol("ni result ni error".into()))
}

#[cfg(unix)]
pub mod transport {
    use std::{
        io::{self, BufRead, BufReader, Write},
        os::unix::{fs::{MetadataExt, PermissionsExt}, net::{UnixListener, UnixStream}},
        path::{Path, PathBuf},
        sync::Arc,
        thread::{self, JoinHandle},
        time::Duration,
    };

    use serde_json::Value;

    pub use super::{ClientError, Handler};
    use super::{Command, parse_reply, serve_lines};

    /// `$XDG_RUNTIME_DIR/dockcraft.sock`, sinon `/tmp/dockcraft-<uid>.sock`.
    pub fn default_socket_path() -> PathBuf {
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
            return PathBuf::from(dir).join("dockcraft.sock");
        }
        let uid = std::fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(0);
        PathBuf::from(format!("/tmp/dockcraft-{uid}.sock"))
    }

    /// Démarre le serveur. Échoue avec `AddrInUse` si une autre instance répond déjà.
    pub fn serve<H: Handler>(path: &Path, handler: Arc<H>) -> io::Result<JoinHandle<()>> {
        if path.exists() {
            if UnixStream::connect(path).is_ok() {
                return Err(io::Error::new(io::ErrorKind::AddrInUse, "une instance de DockCraft est déjà en cours d'exécution"));
            }
            std::fs::remove_file(path)?; // socket orphelin
        }
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(thread::Builder::new().name("dockcraft-ipc".into()).spawn(move || {
            for conn in listener.incoming() {
                match conn {
                    Ok(stream) => {
                        let h = Arc::clone(&handler);
                        let _ = thread::Builder::new().name("dockcraft-ipc-conn".into()).spawn(move || serve_connection(stream, &*h));
                    }
                    Err(e) => tracing::warn!("connexion IPC refusée: {e}"),
                }
            }
        })?)
    }

    fn serve_connection<H: Handler>(stream: UnixStream, handler: &H) {
        let Ok(writer) = stream.try_clone() else { return };
        serve_lines(BufReader::new(stream), writer, handler);
    }

    /// Envoie une commande à l'instance en cours et renvoie le `result` JSON.
    pub fn request(path: &Path, cmd: &Command, timeout: Duration) -> Result<Value, ClientError> {
        let mut stream = UnixStream::connect(path).map_err(|source| ClientError::Connect { path: path.into(), source })?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        let req = serde_json::json!({"jsonrpc":"2.0","id":1,"method":cmd.method(),"params":cmd.params()});
        writeln!(stream, "{req}")?;
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line)?;
        parse_reply(&line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(line: &str) -> Option<Value> {
        dispatch(line, |c| Ok(json!({ "got": format!("{c:?}") })))
    }

    #[test]
    fn json_rpc_badge_roundtrip() {
        let cmd = Command::Badge { app: "firefox.desktop".into(), count: 3 };
        let req = json!({"jsonrpc":"2.0","id":7,"method":cmd.method(),"params":cmd.params()}).to_string();
        let resp = run(&req).unwrap();
        assert_eq!(resp["id"], 7);
        assert!(resp["result"]["got"].as_str().unwrap().contains("Badge"));
    }

    #[test]
    fn app_names_are_normalised() {
        let c = Command::from_rpc("dock.pin", &json!({"app":"firefox"})).unwrap();
        assert_eq!(c, Command::Pin { app: normalize_app_id("firefox") });
        assert!(matches!(&c, Command::Pin { app } if app.starts_with("firefox.")));
    }

    #[test]
    fn mcp_tools_list_and_call() {
        let list = run(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#).unwrap();
        assert!(list["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "dock_bounce"));
        let call = run(r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"dock_bounce","arguments":{"app":"vlc"}}}"#).unwrap();
        assert_eq!(call["result"]["isError"], false);
    }

    #[test]
    fn errors_and_notifications() {
        assert_eq!(run("pas du json").unwrap()["error"]["code"], -32700);
        assert_eq!(run(r#"{"jsonrpc":"2.0","id":1,"method":"nope"}"#).unwrap()["error"]["code"], -32601);
        assert_eq!(run(r#"{"jsonrpc":"2.0","id":1,"method":"dock.badge","params":{"app":"x"}}"#).unwrap()["error"]["code"], -32602);
        assert!(run(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn unix_socket_end_to_end() {
        use std::{sync::Arc, time::Duration};
        struct H;
        impl transport::Handler for H {
            fn handle(&self, c: Command) -> Result<Value, RpcError> {
                Ok(json!({ "echo": c.method() }))
            }
        }
        let path = std::env::temp_dir().join(format!("dockcraft-test-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        transport::serve(&path, Arc::new(H)).unwrap();
        let r = transport::request(&path, &Command::Bounce { app: "x.desktop".into() }, Duration::from_secs(2)).unwrap();
        assert_eq!(r["echo"], "dock.bounce");
        let again = transport::serve(&path, Arc::new(H));
        assert_eq!(again.unwrap_err().kind(), std::io::ErrorKind::AddrInUse);
        let _ = std::fs::remove_file(&path);
    }
}
