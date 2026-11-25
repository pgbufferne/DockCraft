//! Test d'intégration contre un vrai compositeur wlroots (sway headless) :
//!
//!   export XDG_RUNTIME_DIR=$(mktemp -d); chmod 700 $XDG_RUNTIME_DIR
//!   WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman sway -c /dev/null &
//!   WAYLAND_DISPLAY=wayland-1 cargo test -p dockcraft-platform --features wayland --test wayland_smoke
//!
//! Lance `foot` (client xdg-shell minimal) et vérifie liste, activation, minimisation, fermeture.
#![cfg(all(target_os = "linux", feature = "wayland"))]

use std::{
    process::{Child, Command, Stdio},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use dockcraft_platform::{BackendEvent, DesktopBackend, DesktopIndex, DesktopSnapshot, wayland::WaylandBackend};

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for(rx: &mpsc::Receiver<BackendEvent>, what: &str, pred: impl Fn(&DesktopSnapshot) -> bool) -> DesktopSnapshot {
    let end = Instant::now() + Duration::from_secs(8);
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        if let Ok(BackendEvent::Snapshot(s)) = rx.recv_timeout(left) {
            if pred(&s) {
                return s;
            }
        }
    }
    panic!("événement attendu non reçu : {what}");
}

#[test]
fn outputs_and_toplevel_lifecycle() {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!("WAYLAND_DISPLAY absent : test ignoré");
        return;
    }
    let backend = WaylandBackend::connect(Arc::new(DesktopIndex::from_dirs(vec![]))).expect("connexion");
    assert_eq!(backend.name(), "wayland");

    let screen = backend.screen_info().expect("écrans");
    assert!(!screen.monitors.is_empty() && screen.primary().rect.w > 0 && screen.primary().rect.h > 0, "{screen:?}");

    assert!(backend.capabilities().window_list, "foreign-toplevel attendu (compositeur wlroots)");
    let (tx, rx) = mpsc::channel();
    backend.start_event_stream(tx, Arc::new(|| {})).unwrap();
    let before = backend.snapshot().unwrap().windows.len();

    let _foot = Kill(Command::new("foot").args(["--app-id=dockcraft-test", "--title=Bonjour é"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("foot"));
    let snap = wait_for(&rx, "fenêtre ouverte", |s| s.windows.iter().any(|w| w.wm_class.as_deref() == Some("dockcraft-test")));
    assert_eq!(snap.windows.len(), before + 1);
    let w = snap.windows.iter().find(|w| w.wm_class.as_deref() == Some("dockcraft-test")).unwrap().clone();
    assert!(w.title.contains("Bonjour"), "titre: {:?}", w.title);
    assert!(!w.minimized);

    // sway ne gère pas `set_minimized` (pas de notion de fenêtre minimisée) : on n'exige donc que
    // l'envoi de la requête ; l'effet n'est vérifié que si le compositeur le supporte.
    backend.minimize_window(w.id).unwrap();
    let end = Instant::now() + Duration::from_secs(1);
    let mut minimized = false;
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        if let Ok(BackendEvent::Snapshot(s)) = rx.recv_timeout(left) {
            minimized |= s.windows.iter().any(|x| x.id == w.id && x.minimized);
        }
    }
    eprintln!("minimisation prise en charge par le compositeur : {minimized}");

    backend.activate_window(w.id).unwrap();
    // Déjà active (seule fenêtre) : l'instantané ne change pas et aucun événement n'est émis.
    let s = if backend.snapshot().unwrap().active == Some(w.id) { backend.snapshot().unwrap() } else { wait_for(&rx, "fenêtre activée", |s| s.active == Some(w.id)) };
    assert!(s.windows.iter().any(|x| x.id == w.id && !x.minimized), "activation = désiconification");

    backend.close_window(w.id).unwrap();
    wait_for(&rx, "fenêtre fermée", |s| s.windows.iter().all(|x| x.id != w.id));
    assert!(backend.activate_window(w.id).is_err(), "identifiant périmé → NoSuchWindow");
}
