//! Transport IPC Windows : named pipe `\\.\pipe\dockcraft-<utilisateur>`.
//!
//! Mêmes signatures que `dockcraft_core::ipc::transport` (Unix) : `default_socket_path`, `serve`,
//! `request`. Le protocole (JSON-RPC, une ligne par message) est celui de `dockcraft_core::ipc`.
//!
//! * un seul `unsafe` « métier » : la création du pipe (`CreateNamedPipeW`) et de son descripteur de
//!   sécurité ; tout le reste (lecture, écriture, client) passe par `std::fs::File` ;
//! * `FILE_FLAG_FIRST_PIPE_INSTANCE` : une seconde instance de DockCraft échoue avec `AddrInUse` ;
//! * `PIPE_REJECT_REMOTE_CLIENTS` + DACL « propriétaire et SYSTEM » : pas d'accès réseau, pas d'accès
//!   d'un autre utilisateur (équivalent du `0600` du socket Unix).

use std::{
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, Write},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, RawHandle},
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

// Réexportés : `Handler` / `ClientError` doivent exister sous Windows comme sous Unix.
use dockcraft_core::ipc::Command;
pub use dockcraft_core::ipc::{ClientError, Handler, parse_reply, serve_lines};
use serde_json::Value;
use windows::{
    Win32::{
        Foundation::{ERROR_ACCESS_DENIED, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, LocalFree},
        Security::{
            Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
            PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX},
        System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT},
    },
    core::{PCWSTR, w},
};

const BUFFER: u32 = 64 * 1024;
/// Connexions simultanées acceptées, comme le transport Unix.
const MAX_CONNECTIONS: usize = 64;

/// Décrémente le compteur de connexions à la fin du thread, quelle que soit la sortie.
struct ConnectionSlot(Arc<AtomicUsize>);

impl Drop for ConnectionSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// `\\.\pipe\dockcraft-<nom d'utilisateur>` (caractères restreints à `[A-Za-z0-9_-]`).
pub fn default_socket_path() -> PathBuf {
    let user: String = std::env::var("USERNAME").unwrap_or_default().chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let user = if user.is_empty() { "user".to_owned() } else { user };
    PathBuf::from(format!(r"\\.\pipe\dockcraft-{user}"))
}

// ───────────────────────────── serveur ─────────────────────────────

/// Descripteur de sécurité alloué par Windows (`LocalFree` à la destruction).
struct SecurityDescriptor(PSECURITY_DESCRIPTOR);

// Le descripteur est immuable après création et n'est lu que par `CreateNamedPipeW`.
unsafe impl Send for SecurityDescriptor {}

impl SecurityDescriptor {
    /// DACL protégée : contrôle total pour le propriétaire (`OW`) et pour SYSTEM (`SY`), rien d'autre.
    fn owner_only() -> io::Result<Self> {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY : chaîne SDDL statique valide ; `sd` reçoit un bloc libéré par `Drop`.
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(w!("D:P(A;;GA;;;OW)(A;;GA;;;SY)"), SDDL_REVISION_1, &mut sd, None) }.map_err(io::Error::from)?;
        Ok(Self(sd))
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        // SAFETY : bloc alloué par `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.0.0)));
        }
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

/// Crée une instance (une connexion cliente possible) du pipe.
fn create_instance(name: &[u16], sd: &SecurityDescriptor, first: bool) -> io::Result<File> {
    let attributes = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0.0, ..Default::default() };
    let open_mode = if first { PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE } else { PIPE_ACCESS_DUPLEX };
    // SAFETY : `name` est terminé par un NUL et vit pendant l'appel ; `attributes` aussi.
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            open_mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            BUFFER,
            BUFFER,
            0,
            Some(&attributes as *const SECURITY_ATTRIBUTES),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY : `handle` est valide et son propriétaire unique ; `File` le fermera.
    Ok(unsafe { File::from_raw_handle(handle.0 as RawHandle) })
}

/// Bloque jusqu'à ce qu'un client se connecte à cette instance.
fn wait_for_client(pipe: &File) -> io::Result<()> {
    // SAFETY : le handle appartient à `pipe`, vivant pendant l'appel ; pas d'E/S asynchrone.
    match unsafe { ConnectNamedPipe(HANDLE(pipe.as_raw_handle()), None) } {
        Ok(()) => Ok(()),
        // Le client s'est connecté entre la création et l'appel : c'est un succès.
        Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Démarre le serveur. Échoue avec `AddrInUse` si une autre instance a déjà créé le pipe.
pub fn serve<H: Handler>(path: &Path, handler: Arc<H>) -> io::Result<JoinHandle<()>> {
    let name = wide(path);
    let sd = SecurityDescriptor::owner_only()?;
    let mut next = match create_instance(&name, &sd, true) {
        Ok(f) => f,
        // Le pipe existe déjà (FIRST_PIPE_INSTANCE) : accès refusé ou instance occupée.
        Err(e) if matches!(e.raw_os_error(), Some(c) if c == ERROR_ACCESS_DENIED.0 as i32 || c == ERROR_PIPE_BUSY.0 as i32) => {
            return Err(io::Error::new(io::ErrorKind::AddrInUse, "une instance de DockCraft est déjà en cours d'exécution"));
        }
        Err(e) => return Err(e),
    };
    let active = Arc::new(AtomicUsize::new(0));
    thread::Builder::new().name("dockcraft-ipc".into()).spawn(move || {
        loop {
            if let Err(e) = wait_for_client(&next) {
                tracing::warn!("connexion IPC refusée: {e}");
            } else {
                // L'instance suivante est créée avant tout refus, pour ne jamais libérer le nom du pipe.
                let following = match create_instance(&name, &sd, false) {
                    Ok(f) => Some(f),
                    Err(e) => {
                        tracing::error!("IPC arrêtée, création du pipe impossible: {e}");
                        None
                    }
                };
                // Seul ce thread incrémente : le test puis l'ajout ne peuvent pas dépasser le plafond.
                if active.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                    tracing::warn!("connexion IPC refusée : {MAX_CONNECTIONS} connexions déjà ouvertes");
                    drop(next);
                } else {
                    active.fetch_add(1, Ordering::SeqCst);
                    let slot = ConnectionSlot(Arc::clone(&active));
                    let h = Arc::clone(&handler);
                    let connected = next;
                    let _ = thread::Builder::new().name("dockcraft-ipc-conn".into()).spawn(move || {
                        let _slot = slot;
                        serve_connection(connected, &*h);
                    });
                }
                let Some(following) = following else { return };
                next = following;
                continue;
            }
            // Échec de `ConnectNamedPipe` : on garde la même instance et on réessaie après une pause.
            thread::sleep(Duration::from_millis(100));
        }
    })
}

fn serve_connection<H: Handler>(pipe: File, handler: &H) {
    let Ok(writer) = pipe.try_clone() else { return };
    serve_lines(BufReader::new(pipe), writer, handler);
}

// ───────────────────────────── client ─────────────────────────────

/// Envoie une commande à l'instance en cours et renvoie le `result` JSON.
pub fn request(path: &Path, cmd: &Command, timeout: Duration) -> Result<Value, ClientError> {
    let deadline = Instant::now() + timeout;
    let mut pipe = loop {
        match OpenOptions::new().read(true).write(true).open(path) {
            Ok(f) => break f,
            // Toutes les instances sont occupées : le serveur en recrée une aussitôt.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) && Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            Err(source) => return Err(ClientError::Connect { path: path.into(), source }),
        }
    };
    let req = serde_json::json!({"jsonrpc":"2.0","id":1,"method":cmd.method(),"params":cmd.params()});
    writeln!(pipe, "{req}")?;

    // Un `File` n'a pas de délai de lecture : la lecture se fait dans un thread, on attend avec délai.
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut line = String::new();
        let _ = tx.send(BufReader::new(pipe).read_line(&mut line).map(|_| line));
    });
    let line = rx.recv_timeout(timeout).map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "pas de réponse de DockCraft"))??;
    parse_reply(&line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Echo;
    impl Handler for Echo {
        fn handle(&self, c: Command) -> Result<Value, dockcraft_core::ipc::RpcError> {
            Ok(json!({ "echo": c.method() }))
        }
    }

    #[test]
    fn named_pipe_end_to_end() {
        let path = PathBuf::from(format!(r"\\.\pipe\dockcraft-test-{}", std::process::id()));
        serve(&path, Arc::new(Echo)).unwrap();
        let r = request(&path, &Command::Bounce { app: "x.desktop".into() }, Duration::from_secs(2)).unwrap();
        assert_eq!(r["echo"], "dock.bounce");
        // Deux requêtes à la suite : l'instance suivante a bien été recréée.
        let r = request(&path, &Command::State, Duration::from_secs(2)).unwrap();
        assert_eq!(r["echo"], "dock.state");
        let again = serve(&path, Arc::new(Echo));
        assert_eq!(again.unwrap_err().kind(), io::ErrorKind::AddrInUse);
    }

    /// Ouvre une connexion et envoie une requête ; `None` si le serveur la ferme sans répondre.
    fn connect(path: &Path) -> Option<BufReader<File>> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut pipe = loop {
            match OpenOptions::new().read(true).write(true).open(path) {
                Ok(f) => break f,
                Err(e) => assert!(Instant::now() < deadline, "connexion impossible: {e}"),
            }
            thread::sleep(Duration::from_millis(10));
        };
        writeln!(pipe, r#"{{"jsonrpc":"2.0","id":1,"method":"dock.state"}}"#).ok()?;
        let mut reader = BufReader::new(pipe);
        let mut line = String::new();
        (reader.read_line(&mut line).ok()? > 0).then_some(reader)
    }

    #[test]
    fn simultaneous_connections_are_capped() {
        let path = PathBuf::from(format!(r"\\.\pipe\dockcraft-test-cap-{}", std::process::id()));
        serve(&path, Arc::new(Echo)).unwrap();
        let mut open: Vec<_> = (0..MAX_CONNECTIONS).map(|_| connect(&path).expect("sous le plafond")).collect();
        assert!(connect(&path).is_none(), "la 65e connexion doit être refusée");

        // Une place libérée redevient disponible.
        open.pop();
        let deadline = Instant::now() + Duration::from_secs(5);
        while connect(&path).is_none() {
            assert!(Instant::now() < deadline, "place jamais libérée");
            thread::sleep(Duration::from_millis(20));
        }
    }
}
