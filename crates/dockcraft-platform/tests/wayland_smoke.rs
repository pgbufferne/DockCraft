//! Test d'intégration contre un vrai compositeur wlroots (sway headless) — voir `scripts/wayland-smoke.sh` :
//!
//!   export XDG_RUNTIME_DIR=$(mktemp -d); chmod 700 $XDG_RUNTIME_DIR
//!   WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman sway -c /dev/null &
//!   WAYLAND_DISPLAY=wayland-1 cargo test -p dockcraft-platform --features wayland --test wayland_smoke
//!
//! Couvre : écrans, surface layer-shell du dock (ancrage, taille, zone exclusive, région d'entrée),
//! puis liste / activation / minimisation / fermeture des fenêtres (`foot`, client xdg-shell minimal).
#![cfg(all(target_os = "linux", feature = "wayland"))]

use std::{
    process::{Child, Command, Stdio},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use dockcraft_core::{DockPosition, PxRect};
use dockcraft_platform::{
    BackendEvent, DesktopBackend, DesktopIndex, DesktopSnapshot,
    wayland::{WaylandBackend, host_handles},
};

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn foot(app_id: &str, title: &str) -> Kill {
    Kill(Command::new("foot").args([format!("--app-id={app_id}"), format!("--title={title}")]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("foot"))
}

fn wait_for(rx: &mpsc::Receiver<BackendEvent>, what: &str, pred: impl Fn(&DesktopSnapshot) -> bool) -> DesktopSnapshot {
    let end = Instant::now() + Duration::from_secs(8);
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        if let Ok(BackendEvent::Snapshot(s)) = rx.recv_timeout(left)
            && pred(&s)
        {
            return s;
        }
    }
    panic!("événement attendu non reçu : {what}");
}

#[test]
fn dock_surface_and_toplevel_lifecycle() {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!("WAYLAND_DISPLAY absent : test ignoré");
        return;
    }
    let backend = WaylandBackend::connect(Arc::new(DesktopIndex::from_dirs(vec![]))).expect("connexion");
    assert_eq!(backend.name(), "wayland");

    let screen = backend.screen_info().expect("écrans");
    let mon = screen.primary().rect;
    assert!(mon.w > 0 && mon.h > 0, "{screen:?}");
    let caps = backend.capabilities();
    assert!(caps.window_list && caps.minimize && caps.struts && caps.input_region, "{caps:?}");

    // ── Surface layer-shell du dock ────────────────────────────────────────────────────────────
    let handles = host_handles(None).expect("host_handles");
    let win = handles.native_window_id();
    backend.setup_dock_window(win, DockPosition::Bottom).expect("setup_dock_window");
    let want = PxRect::new(mon.x + (mon.w as i32 - 600) / 2, mon.bottom() - 80, 600, 80);
    backend.place_window(win, want).expect("place_window");
    backend.reserve_space(win, Some(Default::default())).expect("reserve_space");

    // `window_geometry` reflète ce que le compositeur a CONFIRMÉ : on attend la configure à la bonne taille.
    let t0 = Instant::now();
    let geo = loop {
        match backend.window_geometry(win) {
            Ok(g) if (g.w, g.h) == (want.w, want.h) => break g,
            other if t0.elapsed() < Duration::from_secs(3) => {
                let _ = other;
                std::thread::sleep(Duration::from_millis(50));
            }
            other => panic!("taille jamais confirmée : {other:?}"),
        }
    };
    assert_eq!(geo.bottom(), mon.bottom(), "collé au bord bas");
    assert_eq!(geo.x, want.x, "centré");
    // Coordonnées LOCALES à la surface du dock (pas absolues).
    backend.set_input_region(win, Some(&[PxRect::new(0, 0, 300, 80)])).expect("région d'entrée");
    backend.set_input_region(win, None).expect("région d'entrée réinitialisée");
    assert!(backend.window_geometry(win + 1).is_err(), "identifiant inconnu rejeté");

    // ── Fenêtres ───────────────────────────────────────────────────────────────────────────────
    let (tx, rx) = mpsc::channel();
    backend.start_event_stream(tx, Arc::new(|| {})).unwrap();
    let before = backend.snapshot().unwrap().windows.len();

    let _own = foot("dockcraft-prefs", "Préférences"); // fenêtre du dock : jamais listée
    let _foot = foot("smoke-test", "Bonjour é");
    let snap = wait_for(&rx, "fenêtre ouverte", |s| s.windows.iter().any(|w| w.wm_class.as_deref() == Some("smoke-test")));
    assert_eq!(snap.windows.len(), before + 1, "la fenêtre dockcraft-* est exclue");
    assert!(snap.background_apps.is_empty() && snap.active_geometry.is_none());
    let w = snap.windows.iter().find(|w| w.wm_class.as_deref() == Some("smoke-test")).unwrap().clone();
    assert!(w.title.contains("Bonjour"), "titre: {:?}", w.title);
    assert!(!w.minimized);

    // Rectangle d'icône en pixels physiques LOCAUX à la surface du dock (origine = son coin haut-gauche), comme pour
    // `set_input_region` → le test annonce ce que le compositeur doit recevoir en `set_rectangle` : les mêmes
    // coordonnées en unités logiques (ici échelle 1).
    let icon = PxRect::new(10, 8, 64, 64);
    println!("EXPECT_SET_RECTANGLE 10 8 64 64");
    backend.set_window_icon_geometry(w.id, win, icon).expect("set_window_icon_geometry");

    // `EXPECT_MINIMIZE=1` (compositeur qui gère `set_minimized`, ex. labwc) : minimisation, restauration par
    // `activate_window` et état « actif » sont exigés. Sous sway, qui ignore `set_minimized`, on n'exige que l'envoi.
    let strict = std::env::var_os("EXPECT_MINIMIZE").is_some();
    backend.minimize_window(w.id).unwrap();
    let minimized = if strict {
        wait_for(&rx, "fenêtre minimisée", |s| s.windows.iter().any(|x| x.id == w.id && x.minimized));
        true
    } else {
        let end = Instant::now() + Duration::from_secs(1);
        let mut m = false;
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            if let Ok(BackendEvent::Snapshot(s)) = rx.recv_timeout(left) {
                m |= s.windows.iter().any(|x| x.id == w.id && x.minimized);
            }
        }
        m
    };
    eprintln!("minimisation prise en charge par le compositeur : {minimized}");

    backend.activate_window(w.id).unwrap();
    let s = if strict {
        wait_for(&rx, "fenêtre restaurée et active", |s| s.active == Some(w.id) && s.windows.iter().any(|x| x.id == w.id && !x.minimized))
    } else if backend.snapshot().unwrap().active == Some(w.id) {
        backend.snapshot().unwrap()
    } else {
        wait_for(&rx, "fenêtre activée", |s| s.active == Some(w.id))
    };
    assert!(s.windows.iter().any(|x| x.id == w.id && !x.minimized), "activation = désiconification");

    backend.close_window(w.id).unwrap();
    wait_for(&rx, "fenêtre fermée", |s| s.windows.iter().all(|x| x.id != w.id));
    assert!(backend.activate_window(w.id).is_err(), "identifiant périmé → NoSuchWindow");
}
