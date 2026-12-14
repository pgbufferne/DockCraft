//! Banc d'empreinte : un dock egui minimal au repos. Affiche la RSS à chaque étape et vérifie qu'aucune
//! frame n'est redessinée tant que rien ne change.
//!   cargo run --release --example idle [-- SECONDES_DE_REPOS]
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use dockcraft_core::{DockPosition, PxRect};
use dockcraft_layer_host::{HostOptions, LayerHost};
use dockcraft_platform::{DesktopBackend, DesktopIndex, wayland::WaylandBackend};

fn status(key: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with(key)).and_then(|l| l.split_whitespace().nth(1)?.parse().ok()))
        .unwrap_or(0)
}

fn main() {
    let idle_secs: u64 = std::env::args().nth(1).and_then(|v| v.parse().ok()).unwrap_or(3);
    let stage = |name: &str| println!("RSS {name:<22} {:>6.1} MiB", status("VmRSS:") as f64 / 1024.0);
    stage("démarrage");
    let backend = WaylandBackend::connect(Arc::new(DesktopIndex::from_dirs(vec![]))).expect("connexion Wayland");
    stage("backend connecté");

    let frames = Arc::new(AtomicUsize::new(0));
    let f = frames.clone();
    let host = LayerHost::spawn(HostOptions::default(), move |ctx, _| {
        f.fetch_add(1, Ordering::SeqCst);
        // egui 0.37 : les panneaux se montrent dans un `&mut Ui` ; avec un `&Context`, on dessine via un peintre de calque.
        let painter = ctx.layer_painter(egui::LayerId::background());
        painter.rect_filled(ctx.content_rect(), 0.0, egui::Color32::from_rgba_unmultiplied(30, 30, 40, 220));
        for i in 0..8u8 {
            let r = egui::Rect::from_min_size(egui::pos2(12.0 + i as f32 * 56.0, 11.0), egui::vec2(48.0, 48.0));
            painter.rect_filled(r, 10.0, egui::Color32::from_rgb(60 + i * 20, 120, 200 - i * 15));
        }
    })
    .expect("hôte");
    let win = host.native_window_id();
    backend.setup_dock_window(win, DockPosition::Bottom).unwrap();
    let mon = backend.screen_info().unwrap().primary().rect;
    backend.place_window(win, PxRect::new(mon.x + (mon.w as i32 - 600) / 2, mon.bottom() - 70, 600, 70)).unwrap();

    let t = Instant::now();
    while frames.load(Ordering::SeqCst) < 2 {
        assert!(t.elapsed() < Duration::from_secs(15), "aucun rendu");
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(500));
    stage("1re frame");
    let before = frames.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_secs(idle_secs));
    stage(&format!("repos ({idle_secs} s)"));
    println!("RSS pic (VmHWM)          {:>6.1} MiB", status("VmHWM:") as f64 / 1024.0);
    println!("frames pendant le repos  {}", frames.load(Ordering::SeqCst) - before);
    host.stop();
}
