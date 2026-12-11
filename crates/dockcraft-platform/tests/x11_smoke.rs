//! Test d'intégration contre un vrai serveur X (Xvfb) : la connexion de test joue le rôle du
//! gestionnaire de fenêtres (SubstructureRedirect sur la racine) et vérifie ce que le backend envoie.
//!
//!   xvfb-run -a -s "-screen 0 1280x800x24" cargo test -p dockcraft-platform --test x11_smoke
#![cfg(all(target_os = "linux", feature = "x11"))]

use std::{
    fs,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use dockcraft_core::{DockPosition, PxRect, WindowId};
use dockcraft_platform::{AppIndex, BackendEvent, DesktopBackend, StrutReservation, x11::X11Backend};
use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        shape::{self, ConnectionExt as _},
        xproto::{Atom, AtomEnum, ChangeWindowAttributesAux, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Window, WindowClass},
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

fn atom(c: &RustConnection, name: &str) -> Atom {
    c.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom
}

fn make_window(c: &RustConnection, root: Window) -> Window {
    let id = c.generate_id().unwrap();
    c.create_window(x11rb::COPY_FROM_PARENT as u8, id, root, 0, 0, 200, 100, 0, WindowClass::INPUT_OUTPUT, x11rb::COPY_FROM_PARENT, &CreateWindowAux::new()).unwrap();
    c.map_window(id).unwrap();
    id
}

fn cardinals(c: &RustConnection, w: Window, prop: Atom, ty: impl Into<Atom>) -> Vec<u32> {
    let r = c.get_property(false, w, prop, ty, 0, 64).unwrap().reply().unwrap();
    r.value32().map(Iterator::collect).unwrap_or_default()
}

/// Messages clients reçus par le « WM » pendant `window`.
fn drain_client_messages(c: &RustConnection, window: Duration) -> Vec<(Atom, [u32; 5])> {
    c.sync().unwrap();
    let mut out = Vec::new();
    let end = Instant::now() + window;
    while Instant::now() < end {
        match c.poll_for_event().unwrap() {
            Some(Event::ClientMessage(m)) => out.push((m.type_, m.data.as_data32())),
            // Comme un vrai WM : avec SubstructureRedirect, les demandes de placement lui sont
            // adressées ; c'est lui qui les exécute (Muffin n'exempte pas les docks de cette règle).
            Some(Event::ConfigureRequest(r)) => {
                c.configure_window(r.window, &ConfigureWindowAux::from_configure_request(&r)).unwrap();
                c.sync().unwrap();
            }
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    out
}

/// Comme `drain_client_messages`, mais s'arrête dès que `done` est satisfait (au plus `timeout`). Le backend et ce test sont deux
/// connexions au serveur X : il ne garantit aucun ordre entre leurs requêtes, et sous charge (CI) un délai fixe ne prouve rien.
fn drain_until(c: &RustConnection, timeout: Duration, mut done: impl FnMut(&[(Atom, [u32; 5])]) -> bool) -> Vec<(Atom, [u32; 5])> {
    c.sync().unwrap();
    let mut out = Vec::new();
    let end = Instant::now() + timeout;
    while Instant::now() < end && !done(&out) {
        match c.poll_for_event().unwrap() {
            Some(Event::ClientMessage(m)) => out.push((m.type_, m.data.as_data32())),
            Some(Event::ConfigureRequest(r)) => {
                c.configure_window(r.window, &ConfigureWindowAux::from_configure_request(&r)).unwrap();
                c.sync().unwrap();
            }
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    out
}

/// Relit `read` jusqu'à obtenir `expected` (5 s au plus), puis échoue avec `what` si ce n'est jamais le cas. À utiliser pour
/// relire, par la connexion de test, ce que le backend vient d'écrire par la sienne.
fn eventually<T: PartialEq + std::fmt::Debug>(what: &str, mut read: impl FnMut() -> T, expected: T) {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if read() == expected {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(read(), expected, "{what}");
}

#[test]
fn dock_properties_window_tracking_and_commands() {
    if std::env::var_os("DISPLAY").is_none() {
        eprintln!("DISPLAY absent : test ignoré");
        return;
    }
    let conn = RustConnection::connect(None);
    let Ok((c, sn)) = conn else {
        eprintln!("X11 inaccessible (headless/CI) : test ignoré");
        return;
    };
    let root = c.setup().roots[sn].root;
    // Rôle du WM : reçoit les messages clients adressés à la racine.
    if c.change_window_attributes(root, &ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY)).unwrap().check().is_err() {
        eprintln!("SUBSTRUCTURE_REDIRECT déjà pris (un WM tourne déjà) : test ignoré");
        return;
    }

    let dir = std::env::temp_dir().join(format!("dockcraft-x11-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("firefox.desktop"), "[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox %u\nIcon=firefox\nStartupWMClass=firefox\n").unwrap();
    let backend = X11Backend::connect(Arc::new(AppIndex::from_dirs(vec![dir.clone()]))).unwrap();

    let (dock, client) = (make_window(&c, root), make_window(&c, root));
    let [net_state, type_atom, dock_atom, sticky, above, desktop_atom, strut_partial, strut_legacy, client_list, active_atom, hidden, net_name, utf8, net_pid, net_icon, wm_change_state, close_atom] =
        [
            "_NET_WM_STATE",
            "_NET_WM_WINDOW_TYPE",
            "_NET_WM_WINDOW_TYPE_DOCK",
            "_NET_WM_STATE_STICKY",
            "_NET_WM_STATE_ABOVE",
            "_NET_WM_DESKTOP",
            "_NET_WM_STRUT_PARTIAL",
            "_NET_WM_STRUT",
            "_NET_CLIENT_LIST",
            "_NET_ACTIVE_WINDOW",
            "_NET_WM_STATE_HIDDEN",
            "_NET_WM_NAME",
            "UTF8_STRING",
            "_NET_WM_PID",
            "_NET_WM_ICON",
            "WM_CHANGE_STATE",
            "_NET_CLOSE_WINDOW",
        ]
        .map(|n| atom(&c, n));

    // ── 1. Propriétés EWMH du dock ──────────────────────────────────────────────
    backend.setup_dock_window(u64::from(dock), DockPosition::Bottom).unwrap();
    eventually("_NET_WM_WINDOW_TYPE_DOCK", || cardinals(&c, dock, type_atom, AtomEnum::ATOM), vec![dock_atom]);
    eventually("tous les bureaux", || cardinals(&c, dock, desktop_atom, AtomEnum::CARDINAL), vec![0xFFFF_FFFF]);
    eventually(
        "STICKY + ABOVE",
        || {
            let state = cardinals(&c, dock, net_state, AtomEnum::ATOM);
            state.contains(&sticky) && state.contains(&above)
        },
        true,
    );
    let msgs = drain_until(&c, Duration::from_secs(5), |m| m.iter().any(|(t, d)| *t == net_state && d[0] == 1 && d[1] == sticky && d[2] == above));
    assert!(msgs.iter().any(|(t, d)| *t == net_state && d[0] == 1 && d[1] == sticky && d[2] == above), "message _NET_WM_STATE (add STICKY, ABOVE) pour une fenêtre déjà mappée: {msgs:?}");

    // ── 2. Struts, position, région d'entrée ────────────────────────────────────
    let screen = backend.screen_info().unwrap();
    assert!(!screen.monitors.is_empty());
    let mon = screen.primary().rect;
    let strut = StrutReservation::for_edge(DockPosition::Bottom, 70, mon, screen.size);
    backend.reserve_space(u64::from(dock), Some(strut)).unwrap();
    eventually("_NET_WM_STRUT_PARTIAL", || cardinals(&c, dock, strut_partial, AtomEnum::CARDINAL), strut.to_partial().to_vec());
    eventually("_NET_WM_STRUT", || cardinals(&c, dock, strut_legacy, AtomEnum::CARDINAL), strut.to_legacy().to_vec());
    backend.reserve_space(u64::from(dock), None).unwrap();
    eventually("libération (auto-hide)", || cardinals(&c, dock, strut_partial, AtomEnum::CARDINAL), vec![0; 12]);

    let rect = PxRect::new(mon.x, mon.y + mon.h as i32 - 150, mon.w, 150);
    backend.place_window(u64::from(dock), rect).unwrap();
    // Le « WM » (cette connexion) honore la demande de placement dès qu'elle lui parvient.
    let _ = drain_until(&c, Duration::from_secs(5), |_| backend.window_geometry(u64::from(dock)).is_ok_and(|g| g == rect));
    assert_eq!(backend.window_geometry(u64::from(dock)).unwrap(), rect, "géométrie réelle mesurée");
    backend.set_input_region(u64::from(dock), Some(&[PxRect::new(100, 90, 300, 60)])).unwrap();
    eventually(
        "région d'entrée (SHAPE)",
        || c.shape_get_rectangles(dock, shape::SK::INPUT).unwrap().reply().unwrap().rectangles.iter().map(|r| (r.x, r.y, r.width, r.height)).collect::<Vec<_>>(),
        vec![(100, 90, 300, 60)],
    );
    backend.set_input_region(u64::from(dock), None).unwrap();
    let g = c.get_geometry(dock).unwrap().reply().unwrap();
    assert_eq!((i32::from(g.x), i32::from(g.y), u32::from(g.width), u32::from(g.height)), (rect.x, rect.y, rect.w, rect.h));

    // ── 3. Fenêtres clientes → application .desktop ────────────────────────────
    c.change_property8(PropMode::REPLACE, client, AtomEnum::WM_CLASS, AtomEnum::STRING, b"Navigator\0firefox\0").unwrap();
    c.change_property8(PropMode::REPLACE, client, net_name, utf8, "Titre é".as_bytes()).unwrap();
    // PID d'un autre processus (init) : les fenêtres de notre propre PID sont volontairement ignorées.
    c.change_property32(PropMode::REPLACE, client, net_pid, AtomEnum::CARDINAL, &[1]).unwrap();
    // 2×2 puis 4×4 (ARGB) : avec min_size = 3 on doit obtenir l'icône 4×4.
    let mut icon = vec![2, 2, 0xff00_0000, 0xff00_0000, 0xff00_0000, 0xff00_0000, 4, 4];
    icon.extend([0xff11_2233u32; 16]);
    c.change_property32(PropMode::REPLACE, client, net_icon, AtomEnum::CARDINAL, &icon).unwrap();
    c.change_property32(PropMode::REPLACE, root, client_list, AtomEnum::WINDOW, &[client, dock]).unwrap();
    c.sync().unwrap();

    let snap = backend.snapshot().unwrap();
    // Le dock (type DOCK) est écarté ; le client est résolu vers firefox.desktop.
    assert_eq!(snap.windows.len(), 1, "{snap:?}");
    // Même fenêtre, mais avec notre propre PID : ignorée (c'est ce qui masque le lanceur intégré).
    c.change_property32(PropMode::REPLACE, client, net_pid, AtomEnum::CARDINAL, &[std::process::id()]).unwrap();
    c.sync().unwrap();
    assert!(backend.snapshot().unwrap().windows.is_empty(), "fenêtres de DockCraft exclues");
    c.change_property32(PropMode::REPLACE, client, net_pid, AtomEnum::CARDINAL, &[1]).unwrap();
    c.sync().unwrap();
    let w = &snap.windows[0];
    assert_eq!((w.id, w.title.as_str(), w.app_id.as_deref(), w.wm_class.as_deref(), w.minimized), (WindowId(u64::from(client)), "Titre é", Some("firefox.desktop"), Some("firefox"), false));
    let img = backend.window_icon(w.id, 3).unwrap().unwrap();
    assert_eq!((img.width, img.height), (4, 4));
    assert_eq!(&img.rgba_premultiplied[..4], &[0x11, 0x22, 0x33, 0xff]);

    // ── 4. Flux d'événements (PropertyNotify) ───────────────────────────────────
    let (tx, rx) = mpsc::channel();
    backend.start_event_stream(tx, Arc::new(|| {})).unwrap();
    let next = |pred: &dyn Fn(&dockcraft_platform::DesktopSnapshot) -> bool| {
        let end = Instant::now() + Duration::from_secs(3);
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            if let Ok(BackendEvent::Snapshot(s)) = rx.recv_timeout(left)
                && pred(&s)
            {
                return s;
            }
        }
        panic!("événement attendu non reçu");
    };
    next(&|s| s.windows.len() == 1 && s.active.is_none());
    c.change_property32(PropMode::REPLACE, root, active_atom, AtomEnum::WINDOW, &[client]).unwrap();
    c.sync().unwrap();
    let with_active = next(&|s| s.active.is_some());
    assert_eq!(with_active.active, Some(WindowId(u64::from(client))));
    assert_eq!(with_active.active_geometry, Some(PxRect::new(0, 0, 200, 100)), "géométrie de la fenêtre active");
    // Déplacement de la fenêtre active : ConfigureNotify → événement léger, sans nouvel instantané.
    c.configure_window(client, &ConfigureWindowAux::new().x(50).y(60)).unwrap();
    c.sync().unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    let moved = loop {
        let left = end.checked_duration_since(Instant::now()).expect("ActiveGeometry attendu");
        if let Ok(BackendEvent::ActiveGeometry(g)) = rx.recv_timeout(left) {
            break g;
        }
    };
    assert_eq!(moved, Some(PxRect::new(50, 60, 200, 100)));
    c.change_property32(PropMode::REPLACE, client, net_state, AtomEnum::ATOM, &[hidden]).unwrap();
    c.sync().unwrap();
    assert!(next(&|s| s.windows.first().is_some_and(|w| w.minimized)).windows[0].minimized, "_NET_WM_STATE_HIDDEN → minimisée");

    // ── 5. Commandes de fenêtre : messages reçus par le « WM » ──────────────────
    let _ = drain_client_messages(&c, Duration::from_millis(50));
    backend.activate_window(WindowId(u64::from(client))).unwrap();
    backend.minimize_window(WindowId(u64::from(client))).unwrap();
    backend.close_window(WindowId(u64::from(client))).unwrap();
    let msgs = drain_until(&c, Duration::from_secs(5), |m| {
        m.iter().any(|(t, d)| *t == active_atom && d[0] == 2) && m.iter().any(|(t, d)| *t == wm_change_state && d[0] == 3) && m.iter().any(|(t, d)| *t == close_atom && d[1] == 2)
    });
    assert!(msgs.iter().any(|(t, d)| *t == active_atom && d[0] == 2), "_NET_ACTIVE_WINDOW (source=pager): {msgs:?}");
    assert!(msgs.iter().any(|(t, d)| *t == wm_change_state && d[0] == 3), "WM_CHANGE_STATE IconicState: {msgs:?}");
    assert!(msgs.iter().any(|(t, d)| *t == close_atom && d[1] == 2), "_NET_CLOSE_WINDOW: {msgs:?}");

    let _ = fs::remove_dir_all(dir);
}
