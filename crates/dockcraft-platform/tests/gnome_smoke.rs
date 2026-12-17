//! Test d'intégration du backend GNOME : un faux pont `org.dockcraft.Shell1` (zbus) tourne sur un bus de session isolé.
//!
//!   dbus-run-session -- cargo test -p dockcraft-platform --features gnome --test gnome_smoke
#![cfg(all(target_os = "linux", feature = "gnome"))]

use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc},
    time::{Duration, Instant},
};

use dockcraft_core::{PxRect, WindowId};
use dockcraft_platform::{BackendError, BackendEvent, DesktopBackend, DesktopIndex, gnome::GnomeBackend};
use zbus::{blocking::Connection, zvariant::OwnedValue};

const NAME: &str = "org.dockcraft.Shell";
const PATH: &str = "/org/dockcraft/Shell";
const IFACE: &str = "org.dockcraft.Shell1";

struct Mock {
    api: u32,
    windows: Vec<String>,
    calls: Vec<(String, u64)>,
}

type Shared = Arc<Mutex<Mock>>;

fn lock(s: &Shared) -> MutexGuard<'_, Mock> {
    s.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Shell(Shared);

impl Shell {
    fn record(&self, method: &str, id: u64) {
        lock(&self.0).calls.push((method.to_owned(), id));
    }
}

#[zbus::interface(name = "org.dockcraft.Shell1")]
impl Shell {
    #[zbus(property)]
    fn api_version(&self) -> u32 {
        lock(&self.0).api
    }

    fn list_windows(&self) -> String {
        format!("[{}]", lock(&self.0).windows.join(","))
    }

    fn activate(&self, id: u64) {
        self.record("Activate", id);
    }

    fn minimize(&self, id: u64) {
        self.record("Minimize", id);
    }

    fn close(&self, id: u64) {
        self.record("Close", id);
    }
}

fn window(id: u64, focused: bool) -> String {
    format!(
        r#"{{"id":{id},"title":"W{id}","app_id":"w{id}.desktop","wm_class":"w{id}","wm_instance":null,"gtk_app_id":null,"pid":4242,"minimized":false,"focused":{focused},"attention":false,"workspace":0,"frame":[0,32,960,524],"scale":1}}"#
    )
}

fn next_event(rx: &mpsc::Receiver<BackendEvent>, what: &str, pred: impl Fn(&BackendEvent) -> bool) -> BackendEvent {
    let end = Instant::now() + Duration::from_secs(5);
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        if let Ok(event) = rx.recv_timeout(left)
            && pred(&event)
        {
            return event;
        }
    }
    panic!("événement attendu non reçu : {what}");
}

fn wait_call(state: &Shared, method: &str, id: u64) {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if lock(state).calls.iter().any(|(m, i)| m == method && *i == id) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("appel {method}({id}) non reçu par le pont");
}

#[test]
fn bridge_snapshot_events_actions_and_owner_changes() {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        eprintln!("DBUS_SESSION_BUS_ADDRESS absent (utiliser dbus-run-session) : test ignoré");
        return;
    }
    let state: Shared = Arc::new(Mutex::new(Mock { api: 1, windows: vec![window(1, true), window(2, false)], calls: vec![] }));
    let Ok(shell) = zbus::blocking::connection::Builder::session().and_then(|b| b.name(NAME)).and_then(|b| b.serve_at(PATH, Shell(state.clone()))).and_then(zbus::blocking::connection::Builder::build)
    else {
        eprintln!("bus de session inaccessible ou {NAME} déjà pris : test ignoré");
        return;
    };
    let index = Arc::new(DesktopIndex::from_dirs(vec![]));

    // ── ApiVersion : seule l'API 2 est acceptée ─────────────────────────────────
    let client = Connection::session().unwrap();
    let version = |c: &Connection| -> u32 {
        let reply = c.call_method(Some(NAME), PATH, Some("org.freedesktop.DBus.Properties"), "Get", &(IFACE, "ApiVersion")).unwrap();
        let body = reply.body();
        let value: OwnedValue = body.deserialize().unwrap();
        u32::try_from(value).unwrap()
    };
    assert_eq!(version(&client), 1);
    assert!(GnomeBackend::connect(index.clone()).is_err(), "API 1 refusée");
    lock(&state).api = 2;
    assert_eq!(version(&client), 2);
    let backend = GnomeBackend::connect(index).expect("connexion au pont");

    assert_eq!(backend.name(), "gnome");
    let caps = backend.capabilities();
    assert!(caps.window_list && caps.minimize && !caps.struts && !caps.positioning, "{caps:?}");

    // ── Instantané ──────────────────────────────────────────────────────────────
    let snap = backend.snapshot().unwrap();
    assert_eq!(snap.windows.iter().map(|w| w.id.0).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(snap.active, Some(WindowId(1)));
    assert_eq!(snap.active_geometry, Some(PxRect::new(0, 32, 960, 524)));
    assert_eq!(snap.windows[0].app_id.as_deref(), Some("w1.desktop"));
    assert!(backend.window_icon(WindowId(1), 32).unwrap().is_none(), "index vide : pas d'icône");

    // ── Flux d'événements ───────────────────────────────────────────────────────
    let (tx, rx) = mpsc::channel();
    backend.start_event_stream(tx, Arc::new(|| {})).unwrap();
    next_event(&rx, "instantané initial", |e| matches!(e, BackendEvent::Snapshot(s) if s.windows.len() == 2));
    lock(&state).windows.push(window(3, false));
    shell.emit_signal(None::<&str>, PATH, IFACE, "WindowsChanged", &()).unwrap();
    next_event(&rx, "WindowsChanged", |e| matches!(e, BackendEvent::Snapshot(s) if s.windows.len() == 3));
    shell.emit_signal(None::<&str>, PATH, IFACE, "ActiveGeometryChanged", &(r#"{"frame":[10,10,100,100],"scale":1}"#,)).unwrap();
    let geometry = next_event(&rx, "ActiveGeometryChanged", |e| matches!(e, BackendEvent::ActiveGeometry(_)));
    assert_eq!(geometry, BackendEvent::ActiveGeometry(Some(PxRect::new(10, 10, 100, 100))));

    // ── Actions ─────────────────────────────────────────────────────────────────
    backend.activate_window(WindowId(1)).unwrap();
    wait_call(&state, "Activate", 1);
    backend.minimize_window(WindowId(2)).unwrap();
    wait_call(&state, "Minimize", 2);
    backend.close_window(WindowId(3)).unwrap();
    wait_call(&state, "Close", 3);
    for result in [backend.activate_window(WindowId(999)), backend.minimize_window(WindowId(999)), backend.close_window(WindowId(999))] {
        assert!(matches!(result, Err(BackendError::NoSuchWindow(999))), "{result:?}");
    }
    assert!(lock(&state).calls.iter().all(|(_, id)| *id != 999), "identifiant inconnu jamais envoyé au pont");

    // ── Perte puis retour du nom `org.dockcraft.Shell` ──────────────────────────
    shell.release_name(NAME).unwrap();
    let kept = backend.snapshot().unwrap();
    assert_eq!(kept.windows.len(), 3, "pont absent : dernier état connu conservé");
    lock(&state).windows = vec![window(1, true)];
    shell.request_name(NAME).unwrap();
    next_event(&rx, "retour du pont", |e| matches!(e, BackendEvent::Snapshot(s) if s.windows.len() == 1));
    assert_eq!(backend.snapshot().unwrap().windows.len(), 1);
}
