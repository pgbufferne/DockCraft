//! Backend GNOME : fenêtres via l'extension « DockCraft Bridge » (D-Bus `org.dockcraft.Shell1`).
//!
//! Le pont ne fournit que la liste des fenêtres et les actions dessus. La géométrie des écrans et le placement
//! du Dock sont délégués à un second backend (X11 via XWayland) quand il est disponible.

mod model;

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use dockcraft_core::{AppCatalog, DockPosition, PxRect, WindowId, WindowInfo};
use zbus::Message;
use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::{DynamicType, OwnedValue};

use crate::backend::{BackendError, BackendEvent, Capabilities, DesktopBackend, DesktopSnapshot, IconImage, NativeWindowId, Result, ScreenInfo, StrutReservation, WakeFn};
use crate::desktop_entry::{DesktopIndex, WindowHints};
use model::{SentState, geometry_from_json, snapshot_from_json};

const BUS_NAME: &str = "org.dockcraft.Shell";
const OBJECT_PATH: &str = "/org/dockcraft/Shell";
const INTERFACE: &str = "org.dockcraft.Shell1";
const API_VERSION: u32 = 2;

const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";

const MATCH_RULES: [&str; 2] = [
    "type='signal',sender='org.dockcraft.Shell',path='/org/dockcraft/Shell',interface='org.dockcraft.Shell1'",
    "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.dockcraft.Shell'",
];

fn dbus_error(e: impl std::fmt::Display) -> BackendError {
    BackendError::Protocol(e.to_string())
}

fn connection_error(e: impl std::fmt::Display) -> BackendError {
    BackendError::Connection(format!("D-Bus: {e}"))
}

fn has_owner(connection: &Connection) -> Result<bool> {
    let reply = connection.call_method(Some(DBUS_NAME), DBUS_PATH, Some(DBUS_NAME), "NameHasOwner", &(BUS_NAME,)).map_err(dbus_error)?;
    let body = reply.body();
    body.deserialize().map_err(dbus_error)
}

/// Refuse toute autre version : la charge utile de `ActiveGeometryChanged` diffère entre les API 1 et 2.
fn check_version(connection: &Connection) -> Result<()> {
    let reply = connection.call_method(Some(BUS_NAME), OBJECT_PATH, Some("org.freedesktop.DBus.Properties"), "Get", &(INTERFACE, "ApiVersion")).map_err(dbus_error)?;
    let body = reply.body();
    let value: OwnedValue = body.deserialize().map_err(dbus_error)?;
    match u32::try_from(value).map_err(dbus_error)? {
        API_VERSION => Ok(()),
        other => Err(BackendError::Connection(format!("pont GNOME en API {other}, API {API_VERSION} requise"))),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Signal {
    WindowsChanged,
    ActiveGeometry(String),
    Owner { present: bool },
}

fn decode_signal(message: &Message) -> Option<Signal> {
    let header = message.header();
    let interface = header.interface()?.as_str();
    let member = header.member()?.as_str();
    let body = message.body();
    match (interface, member) {
        (INTERFACE, "WindowsChanged") => Some(Signal::WindowsChanged),
        (INTERFACE, "ActiveGeometryChanged") => body.deserialize::<String>().ok().map(Signal::ActiveGeometry),
        (DBUS_NAME, "NameOwnerChanged") => {
            let (name, _old, new): (String, String, String) = body.deserialize().ok()?;
            (name == BUS_NAME).then_some(Signal::Owner { present: !new.is_empty() })
        }
        _ => None,
    }
}

/// Partie partagée entre le backend et son thread d'événements.
#[derive(Clone)]
struct Bridge {
    connection: Connection,
    index: Arc<DesktopIndex>,
    /// Dernier état connu, conservé quand le pont disparaît (écran verrouillé).
    last: Arc<Mutex<Option<DesktopSnapshot>>>,
}

impl Bridge {
    fn last(&self) -> MutexGuard<'_, Option<DesktopSnapshot>> {
        self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn call<B: serde::Serialize + DynamicType>(&self, method: &str, body: &B) -> Result<Message> {
        self.connection.call_method(Some(BUS_NAME), OBJECT_PATH, Some(INTERFACE), method, body).map_err(dbus_error)
    }

    fn resolve_app_id(&self, w: &WindowInfo) -> Option<String> {
        let hints = WindowHints { wm_class: w.wm_class.as_deref(), wm_instance: w.wm_instance.as_deref(), gtk_application_id: w.gtk_app_id.as_deref(), pid: w.pid };
        self.index.resolve(&hints).map(|entry| entry.id.clone())
    }

    fn fetch(&self) -> Result<DesktopSnapshot> {
        let reply = self.call("ListWindows", &())?;
        let body = reply.body();
        let json: String = body.deserialize().map_err(dbus_error)?;
        let snapshot = snapshot_from_json(&json, std::process::id(), |w| self.resolve_app_id(w)).map_err(dbus_error)?;
        *self.last() = Some(snapshot.clone());
        Ok(snapshot)
    }

    fn run(self, messages: MessageIterator, tx: Sender<BackendEvent>, wake: WakeFn) {
        let mut sent = SentState::default();
        let mut compatible = true;
        let refresh = |sent: &mut SentState| match self.fetch() {
            Ok(snapshot) => sent.snapshot(snapshot),
            Err(e) => {
                tracing::debug!("ListWindows : {e}");
                None
            }
        };
        let publish = |event: Option<BackendEvent>| match event {
            Some(event) => {
                let delivered = tx.send(event).is_ok();
                wake();
                delivered
            }
            None => true,
        };

        if !publish(refresh(&mut sent)) {
            return;
        }
        for message in messages {
            let message = match message {
                Ok(message) => message,
                Err(e) => {
                    tracing::warn!("flux D-Bus interrompu : {e}");
                    break;
                }
            };
            let event = match decode_signal(&message) {
                Some(Signal::WindowsChanged) if compatible => refresh(&mut sent),
                Some(Signal::ActiveGeometry(json)) if compatible => geometry_from_json(&json).ok().and_then(|g| sent.geometry(g)),
                Some(Signal::Owner { present: true }) => {
                    compatible = check_version(&self.connection).inspect_err(|e| tracing::warn!("{e}")).is_ok();
                    if compatible { refresh(&mut sent) } else { None }
                }
                _ => None,
            };
            if !publish(event) {
                break;
            }
        }
    }
}

/// Relaie les seuls changements d'écran du backend d'affichage ; ses instantanés sont ignorés.
fn forward_screen_changes(docking: &dyn DesktopBackend, tx: Sender<BackendEvent>, wake: WakeFn) -> Result<()> {
    let (screen_tx, screen_rx) = mpsc::channel();
    docking.start_event_stream(screen_tx, Arc::new(|| {}))?;
    std::thread::Builder::new().name("dockcraft-gnome-screen".into()).spawn(move || {
        for event in screen_rx {
            if matches!(event, BackendEvent::ScreenChanged) {
                if tx.send(event).is_err() {
                    break;
                }
                wake();
            }
        }
    })?;
    Ok(())
}

pub struct GnomeBackend {
    bridge: Bridge,
    docking: Option<Arc<dyn DesktopBackend>>,
}

impl GnomeBackend {
    /// Échoue si le pont n'est pas sur le bus de session ou s'il n'est pas en API 2.
    pub fn connect(index: Arc<DesktopIndex>) -> Result<Self> {
        let connection = Connection::session().map_err(connection_error)?;
        if !has_owner(&connection)? {
            return Err(BackendError::Connection(format!("{BUS_NAME} absent du bus de session")));
        }
        check_version(&connection)?;
        Ok(Self { bridge: Bridge { connection, index, last: Arc::default() }, docking: None })
    }

    /// Backend chargé des écrans et de la fenêtre du Dock, que le pont ne couvre pas.
    pub fn with_docking(mut self, docking: Option<Arc<dyn DesktopBackend>>) -> Self {
        self.docking = docking;
        self
    }

    fn docking(&self, feature: &'static str) -> Result<&dyn DesktopBackend> {
        self.docking.as_deref().ok_or(BackendError::Unsupported { backend: "gnome", feature })
    }

    fn window_action(&self, method: &str, id: WindowId) -> Result<()> {
        // Le pont ignore en silence un identifiant inconnu : on le vérifie ici.
        let unknown = self.bridge.last().as_ref().is_some_and(|s| s.windows.iter().all(|w| w.id != id));
        if unknown {
            return Err(BackendError::NoSuchWindow(id.0));
        }
        self.bridge.call(method, &(id.0,)).map(drop)
    }
}

impl DesktopBackend for GnomeBackend {
    fn name(&self) -> &'static str {
        "gnome"
    }

    fn capabilities(&self) -> Capabilities {
        let input_region = self.docking.as_deref().is_some_and(|d| d.capabilities().input_region);
        Capabilities { struts: false, input_region, window_list: true, minimize: true, positioning: false }
    }

    fn screen_info(&self) -> Result<ScreenInfo> {
        self.docking("screen_info")?.screen_info()
    }

    fn setup_dock_window(&self, window: NativeWindowId, edge: DockPosition) -> Result<()> {
        self.docking("setup_dock_window")?.setup_dock_window(window, edge)
    }

    fn setup_popup_window(&self, window: NativeWindowId) -> Result<()> {
        self.docking.as_deref().map_or(Ok(()), |d| d.setup_popup_window(window))
    }

    fn window_geometry(&self, window: NativeWindowId) -> Result<PxRect> {
        self.docking("window_geometry")?.window_geometry(window)
    }

    fn place_window(&self, window: NativeWindowId, rect: PxRect) -> Result<()> {
        self.docking("place_window")?.place_window(window, rect)
    }

    fn reserve_space(&self, _window: NativeWindowId, strut: Option<StrutReservation>) -> Result<()> {
        match strut {
            None => Ok(()),
            Some(_) => Err(BackendError::Unsupported { backend: "gnome", feature: "struts" }),
        }
    }

    fn set_input_region(&self, window: NativeWindowId, region: Option<&[PxRect]>) -> Result<()> {
        self.docking("set_input_region")?.set_input_region(window, region)
    }

    fn snapshot(&self) -> Result<DesktopSnapshot> {
        self.bridge.fetch().or_else(|e| match has_owner(&self.bridge.connection) {
            Ok(false) => Ok(self.bridge.last().clone().unwrap_or_default()),
            _ => Err(e),
        })
    }

    fn start_event_stream(&self, tx: Sender<BackendEvent>, wake: WakeFn) -> Result<()> {
        // Connexion réservée aux signaux : un flux en retard ne doit pas bloquer les réponses aux appels.
        let signals = Connection::session().map_err(connection_error)?;
        let messages = MessageIterator::from(signals.clone());
        for rule in MATCH_RULES {
            signals.call_method(Some(DBUS_NAME), DBUS_PATH, Some(DBUS_NAME), "AddMatch", &(rule,)).map_err(dbus_error)?;
        }
        if let Some(docking) = self.docking.as_deref()
            && let Err(e) = forward_screen_changes(docking, tx.clone(), wake.clone())
        {
            tracing::warn!("changements d'écran non suivis : {e}");
        }

        let bridge = self.bridge.clone();
        std::thread::Builder::new().name("dockcraft-gnome".into()).spawn(move || bridge.run(messages, tx, wake))?;
        Ok(())
    }

    fn activate_window(&self, id: WindowId) -> Result<()> {
        self.window_action("Activate", id)
    }

    fn minimize_window(&self, id: WindowId) -> Result<()> {
        self.window_action("Minimize", id)
    }

    fn close_window(&self, id: WindowId) -> Result<()> {
        self.window_action("Close", id)
    }

    fn window_icon(&self, id: WindowId, min_size: u32) -> Result<Option<IconImage>> {
        let app_id = self.bridge.last().as_ref().and_then(|s| s.windows.iter().find(|w| w.id == id)).and_then(|w| w.app_id.clone());
        Ok(app_id.and_then(|app_id| {
            let name = self.bridge.index.icon_name(&app_id)?;
            crate::icons::resolve_icon(&name, min_size, &crate::icons::detect_icon_theme())
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal<B: serde::Serialize + DynamicType>(interface: &str, member: &str, body: &B) -> Message {
        Message::signal(OBJECT_PATH, interface, member).unwrap().build(body).unwrap()
    }

    #[test]
    fn bridge_signals_are_decoded() {
        assert_eq!(decode_signal(&signal(INTERFACE, "WindowsChanged", &())), Some(Signal::WindowsChanged));
        let geometry = signal(INTERFACE, "ActiveGeometryChanged", &("null",));
        assert_eq!(decode_signal(&geometry), Some(Signal::ActiveGeometry("null".into())));
        assert_eq!(decode_signal(&signal(INTERFACE, "ActiveGeometryChanged", &(1u32,))), None);
    }

    #[test]
    fn name_owner_changes_are_decoded() {
        let owner = |name: &str, new: &str| decode_signal(&signal(DBUS_NAME, "NameOwnerChanged", &(name, "", new)));
        assert_eq!(owner(BUS_NAME, ":1.42"), Some(Signal::Owner { present: true }));
        assert_eq!(owner(BUS_NAME, ""), Some(Signal::Owner { present: false }));
        assert_eq!(owner("org.example.Other", ":1.42"), None);
    }
}
