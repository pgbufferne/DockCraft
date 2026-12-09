//! Contrôle à distance : JSON-RPC 2.0, un message JSON par ligne, sur un socket Unix local.
//!
//! Le même socket parle aussi un sous-ensemble de MCP (`initialize`, `tools/list`,
//! `tools/call`) : un client MCP peut s'y brancher via un pont stdio (`socat - UNIX-CONNECT:…`).
//!
//! Exemple (ce que fait `dockcraft --badge firefox 3`) :
//! ```json
//! {"jsonrpc":"2.0","id":1,"method":"dock.badge","params":{"app":"firefox","count":3}}
//! ```

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::normalize_app_id;

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Pin {
        app: String,
    },
    Unpin {
        app: String,
    },
    Badge {
        app: String,
        count: u32,
    },
    Bounce {
        app: String,
    },
    Reload,
    State,
    Quit,
    /// Ouvre la fenêtre de préférences (onglet : `appearance`, `position`, `windows`, `advanced`).
    Prefs {
        tab: Option<String>,
    },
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

/// Longueur maximale d'un identifiant d'application (largement au-dessus de tout nom de fichier `.desktop` réel).
const MAX_APP_ID_LEN: usize = 256;
/// Taille maximale d'une requête (une ligne JSON) : un client local ne doit pas pouvoir remplir la mémoire du Dock.
pub const MAX_LINE_LEN: usize = 64 * 1024;

fn str_param(params: &Value, key: &str) -> Result<String, RpcError> {
    let value = params.get(key).and_then(Value::as_str).ok_or_else(|| RpcError::invalid_params(format!("paramètre texte « {key} » manquant")))?;
    if value.len() > MAX_APP_ID_LEN {
        return Err(RpcError::invalid_params(format!("paramètre « {key} » trop long (maximum {MAX_APP_ID_LEN} octets)")));
    }
    Ok(value.to_owned())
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
            // Seuls les outils annoncés par `tools/list` sont appelables par un agent : `dock_quit` reste réservé à la CLI locale.
            let listed = tool_descriptors().as_array().is_some_and(|tools| tools.iter().any(|t| t["name"] == name));
            let command = if listed { Command::from_rpc(name, &args) } else { Err(RpcError::method_not_found(name)) };
            command.and_then(&mut handle).map(|v| json!({ "content": [{ "type": "text", "text": v.to_string() }], "isError": false }))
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
    Connect {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("erreur d'entrée/sortie: {0}")]
    Io(#[from] std::io::Error),
    #[error("réponse invalide: {0}")]
    Protocol(String),
    #[error(transparent)]
    Rpc(#[from] RpcError),
}

/// Boucle serveur d'une connexion : une requête JSON par ligne, une réponse par ligne.
/// Indépendante du transport (socket Unix, named pipe…). Une ligne de plus de [`MAX_LINE_LEN`] octets met fin à la connexion.
pub fn serve_lines<R: std::io::BufRead, W: std::io::Write, H: Handler>(mut reader: R, mut writer: W, handler: &H) {
    use std::io::{BufRead, Read};
    let mut buf = Vec::new();
    loop {
        buf.clear();
        // On ne lit jamais plus de MAX_LINE_LEN + 1 octets avant de trouver la fin de ligne.
        match (&mut reader).take(MAX_LINE_LEN as u64 + 1).read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if buf.len() > MAX_LINE_LEN && !buf.ends_with(b"\n") {
            let e = RpcError { code: -32600, message: format!("requête trop longue (maximum {MAX_LINE_LEN} octets)") };
            let _ = writeln!(writer, "{}", err_response(&Value::Null, &e));
            return;
        }
        let line = String::from_utf8_lossy(&buf);
        if line.trim().is_empty() {
            continue;
        }
        if let Some(resp) = dispatch(&line, |cmd| handler.handle(cmd))
            && writeln!(writer, "{resp}").is_err()
        {
            return;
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
        os::unix::{
            fs::{MetadataExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
        path::{Path, PathBuf},
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        thread::{self, JoinHandle},
        time::Duration,
    };

    use serde_json::Value;

    pub use super::{ClientError, Command, Handler, parse_reply, serve_lines};

    /// Connexions simultanées acceptées : bien plus que n'en ouvrent la CLI et un agent MCP, mais pas illimité.
    const MAX_CONNECTIONS: usize = 64;

    fn current_uid() -> u32 {
        std::fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(0)
    }

    /// Dossier de repli quand `$XDG_RUNTIME_DIR` n'existe pas : un dossier privé à l'utilisateur, jamais un nom fixe dans `/tmp`.
    fn fallback_dir() -> PathBuf {
        PathBuf::from(format!("/tmp/dockcraft-{}", current_uid()))
    }

    /// `$XDG_RUNTIME_DIR/dockcraft.sock`, sinon `/tmp/dockcraft-<uid>/dockcraft.sock` (dossier en `0700`, voir [`serve`]).
    pub fn default_socket_path() -> PathBuf {
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
            return PathBuf::from(dir).join("dockcraft.sock");
        }
        fallback_dir().join("dockcraft.sock")
    }

    /// Si le socket est dans le dossier de repli de `/tmp`, le crée en `0700` et vérifie qu'il appartient bien à l'utilisateur
    /// courant (un autre utilisateur ne peut ni y déposer un faux socket, ni se glisser entre `bind` et `chmod`).
    fn prepare_socket_dir(path: &Path) -> io::Result<()> {
        match path.parent().filter(|d| *d == fallback_dir()) {
            Some(dir) => ensure_private_dir(dir),
            None => Ok(()),
        }
    }

    /// Crée `dir` en `0700` s'il n'existe pas ; refuse un dossier existant qui n'est pas un vrai dossier (lien symbolique…), qui
    /// appartient à quelqu'un d'autre ou qui est accessible à d'autres utilisateurs.
    pub(super) fn ensure_private_dir(dir: &Path) -> io::Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        match std::fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let meta = std::fs::symlink_metadata(dir)?; // sans suivre un éventuel lien symbolique
        if !meta.is_dir() || meta.uid() != current_uid() || meta.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("{} n'est pas un dossier privé de l'utilisateur courant", dir.display())));
        }
        Ok(())
    }

    /// Décrémente le compteur de connexions à la fin du thread, quelle que soit la sortie.
    struct ConnectionSlot(Arc<AtomicUsize>);
    impl Drop for ConnectionSlot {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// Démarre le serveur. Échoue avec `AddrInUse` si une autre instance répond déjà.
    pub fn serve<H: Handler>(path: &Path, handler: Arc<H>) -> io::Result<JoinHandle<()>> {
        prepare_socket_dir(path)?;
        if path.exists() {
            if UnixStream::connect(path).is_ok() {
                return Err(io::Error::new(io::ErrorKind::AddrInUse, "une instance de DockCraft est déjà en cours d'exécution"));
            }
            std::fs::remove_file(path)?; // socket orphelin
        }
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        let active = Arc::new(AtomicUsize::new(0));
        thread::Builder::new().name("dockcraft-ipc".into()).spawn(move || {
            for conn in listener.incoming() {
                match conn {
                    Ok(stream) => {
                        if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                            active.fetch_sub(1, Ordering::SeqCst);
                            tracing::warn!("connexion IPC refusée : {MAX_CONNECTIONS} connexions déjà ouvertes");
                            continue; // `stream` est fermé ici
                        }
                        let slot = ConnectionSlot(Arc::clone(&active));
                        let h = Arc::clone(&handler);
                        let _ = thread::Builder::new().name("dockcraft-ipc-conn".into()).spawn(move || {
                            let _slot = slot;
                            serve_connection(stream, &*h);
                        });
                    }
                    Err(e) => tracing::warn!("connexion IPC refusée: {e}"),
                }
            }
        })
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
        // Freedesktop : `firefox` → `firefox.desktop`. Windows : l'identifiant du catalogue est gardé tel quel, et un
        // suffixe `.desktop` hérité d'une ancienne configuration est retiré (voir `normalize_app_id`).
        let pin = |app: &str| Command::from_rpc("dock.pin", &json!({ "app": app })).unwrap();
        if cfg!(windows) {
            assert_eq!(pin("firefox"), Command::Pin { app: "firefox".into() });
            assert_eq!(pin("firefox.desktop"), Command::Pin { app: "firefox".into() });
        } else {
            assert_eq!(pin("firefox"), Command::Pin { app: "firefox.desktop".into() });
            assert_eq!(pin("firefox.desktop"), Command::Pin { app: "firefox.desktop".into() });
        }
    }

    #[test]
    fn mcp_tools_list_and_call() {
        let list = run(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#).unwrap();
        assert!(list["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "dock_bounce"));
        let call = run(r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"dock_bounce","arguments":{"app":"vlc"}}}"#).unwrap();
        assert_eq!(call["result"]["isError"], false);
    }

    #[test]
    fn mcp_agents_cannot_quit_the_dock_but_the_cli_can() {
        let call = run(r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dock_quit","arguments":{}}}"#).unwrap();
        assert_eq!(call["error"]["code"], -32601, "dock_quit n'est pas un outil MCP");
        let call = run(r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"dock.quit"}}"#).unwrap();
        assert_eq!(call["error"]["code"], -32601);
        let cli = run(r#"{"jsonrpc":"2.0","id":3,"method":"dock.quit"}"#).unwrap();
        assert!(cli["result"]["got"].as_str().unwrap().contains("Quit"), "la CLI garde dock.quit");
    }

    #[test]
    fn oversized_app_ids_are_rejected() {
        let long = "a".repeat(MAX_APP_ID_LEN + 1);
        let e = Command::from_rpc("dock.pin", &json!({ "app": long })).unwrap_err();
        assert_eq!(e.code, -32602);
        assert!(Command::from_rpc("dock.pin", &json!({ "app": "a".repeat(MAX_APP_ID_LEN) })).is_ok());
    }

    struct Echo;
    impl Handler for Echo {
        fn handle(&self, cmd: Command) -> Result<Value, RpcError> {
            Ok(json!({ "got": format!("{cmd:?}") }))
        }
    }

    #[test]
    fn serve_lines_answers_each_line_and_cuts_off_oversized_ones() {
        let mut out = Vec::new();
        serve_lines(&b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"dock.state\"}\n\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n"[..], &mut out, &Echo);
        assert_eq!(String::from_utf8(out).unwrap().lines().count(), 2, "une réponse par requête, lignes vides ignorées");

        // Une ligne géante, sans fin de ligne : refusée sans être lue en entier, et la connexion est coupée.
        let giant = vec![b'x'; MAX_LINE_LEN * 4];
        let mut out = Vec::new();
        serve_lines(&giant[..], &mut out, &Echo);
        let reply: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(reply["error"]["code"], -32600);
    }

    #[cfg(unix)]
    #[test]
    fn the_socket_directory_must_be_private_and_ours() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
        let base = std::env::temp_dir().join(format!("dockcraft-ipc-test-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        // Création : 0700 et à nous.
        let dir = base.join("prive");
        transport::ensure_private_dir(&dir).unwrap();
        let meta = std::fs::symlink_metadata(&dir).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o700);
        assert_eq!(meta.uid(), std::fs::metadata("/proc/self").unwrap().uid());
        // Déjà là et privé : accepté.
        transport::ensure_private_dir(&dir).unwrap();
        // Accessible aux autres (0755) : refusé.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(transport::ensure_private_dir(&dir).unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
        // Lien symbolique vers un dossier (piège classique dans /tmp) : refusé, même si la cible est privée.
        let target = base.join("cible");
        transport::ensure_private_dir(&target).unwrap();
        let link = base.join("lien");
        symlink(&target, &link).unwrap();
        assert_eq!(transport::ensure_private_dir(&link).unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
        std::fs::remove_dir_all(&base).ok();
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
