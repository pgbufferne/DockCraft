//! Surfaces secondaires sous sway headless : popup (`xdg_popup`, avec/sans `grab`), overlay du lanceur (couche
//! `overlay`, clavier exclusif, touches et `Échap`), fenêtre `xdg_toplevel` (`app_id` = `dockcraft`).
//! Lancer via `scripts/host-smoke.sh` (sway + lavapipe + grim + wtype). Sans `WAYLAND_DISPLAY` : ignoré.
mod common;

use std::{
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use common::{Kill, RED, Vp, dnd_source::DndSource, near, px, screenshot};
use dockcraft_core::{DockPosition, PxRect};
use dockcraft_layer_host::{CloseFn, FrameInfo, HostOptions, LayerHost, OverlayOptions, PopupOptions, ToplevelOptions};
use dockcraft_platform::{DesktopBackend, DesktopIndex, wayland::WaylandBackend};

const GREEN: [u8; 3] = [20, 200, 60];
const BLUE: [u8; 3] = [30, 60, 220];
const MAGENTA: [u8; 3] = [220, 30, 200];

type Shot = (usize, usize, Vec<u8>);

fn eventually(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(8), "délai dépassé : {what}");
        std::thread::sleep(Duration::from_millis(60));
    }
}

/// Reprend des captures jusqu'à ce que `cond` soit vrai (le compositeur affiche avec un léger retard).
fn shot_where(what: &str, cond: impl Fn(&Shot) -> bool) -> Shot {
    let t = Instant::now();
    loop {
        let s = screenshot();
        if cond(&s) {
            return s;
        }
        if t.elapsed() >= Duration::from_secs(8) {
            // Dernière capture sauvegardée pour diagnostic (PPM P6).
            let mut f = format!("P6\n{} {}\n255\n", s.0, s.1).into_bytes();
            f.extend_from_slice(&s.2);
            let _ = std::fs::write("/tmp/surfaces_last_fail.ppm", f);
            panic!("capture jamais conforme : {what} (dernière capture : /tmp/surfaces_last_fail.ppm)");
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn count_near(s: &Shot, c: [u8; 3]) -> usize {
    s.2.as_chunks::<3>().0.iter().filter(|p| near([p[0], p[1], p[2]], c)).count()
}

/// Interface qui peint tout l'arrière-plan d'une couleur unie et compte ses frames.
fn solid(color: [u8; 3], frames: Arc<AtomicUsize>) -> impl FnMut(&egui::Context, &FrameInfo) + Send + 'static {
    move |ctx, _| {
        frames.fetch_add(1, Ordering::SeqCst);
        ctx.layer_painter(egui::LayerId::background()).rect_filled(ctx.content_rect(), 0.0, egui::Color32::from_rgb(color[0], color[1], color[2]));
    }
}

/// Temps CPU consommé par le processus (utime + stime, en ticks de 10 ms).
fn cpu_ticks() -> u64 {
    let stat = std::fs::read_to_string("/proc/self/stat").expect("/proc/self/stat");
    // Après la parenthèse fermante du nom : état (champ 3), puis … utime (champ 14) et stime (champ 15).
    let fields: Vec<&str> = stat[stat.rfind(')').unwrap() + 2..].split_whitespace().collect();
    fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap()
}

fn counter() -> (Arc<AtomicUsize>, CloseFn) {
    let n = Arc::new(AtomicUsize::new(0));
    let c = n.clone();
    (
        n,
        Arc::new(move || {
            c.fetch_add(1, Ordering::SeqCst);
        }),
    )
}

fn sway_tree() -> String {
    let out = Command::new("swaymsg").args(["-t", "get_tree"]).output().expect("swaymsg");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn secondary_surfaces_lifecycle() {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!("WAYLAND_DISPLAY absent : test ignoré");
        return;
    }
    let scale: f32 = std::env::var("OUTPUT_SCALE").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
    let phys = |v: f32| (v * scale).round() as i32;
    let backend = WaylandBackend::connect(Arc::new(DesktopIndex::from_dirs(vec![]))).expect("connexion");

    // ── Dock : 400×60 points collé en bas, rouge ───────────────────────────────────────────────
    let main_frames = Arc::new(AtomicUsize::new(0));
    // Ce que le dock voit du glisser-déposer : survol en cours, fichiers déposés et position locale (points).
    #[derive(Default)]
    struct Dnd {
        hovered: bool,
        dropped: Vec<std::path::PathBuf>,
        at: Option<egui::Pos2>,
        hover_at: Option<egui::Pos2>,
    }
    let dnd: Arc<Mutex<Dnd>> = Arc::default();
    let (dnd_ui, mf) = (dnd.clone(), main_frames.clone());
    let host = LayerHost::spawn(HostOptions::default(), move |ctx, _| {
        mf.fetch_add(1, Ordering::SeqCst);
        ctx.layer_painter(egui::LayerId::background()).rect_filled(ctx.content_rect(), 0.0, egui::Color32::from_rgb(RED[0], RED[1], RED[2]));
        ctx.input(|i| {
            let mut d = dnd_ui.lock().unwrap();
            d.hovered = !i.raw.hovered_files.is_empty();
            if d.hovered {
                d.hover_at = i.pointer.hover_pos();
            }
            if !i.raw.dropped_files.is_empty() {
                d.dropped = i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect();
                d.at = i.pointer.hover_pos();
            }
        });
    })
    .expect("hôte");
    let win = host.native_window_id();
    backend.setup_dock_window(win, DockPosition::Bottom).unwrap();
    let t = Instant::now();
    let mon = loop {
        let m = backend.screen_info().unwrap().primary().rect;
        if (m.w, m.h) == (1920, 1080) {
            break m;
        }
        assert!(t.elapsed() < Duration::from_secs(5), "écran physique incohérent : {m:?}");
        std::thread::sleep(Duration::from_millis(30));
    };
    let (pw, ph) = dockcraft_platform::wayland::buffer_size((400, 60), scale);
    backend.place_window(win, PxRect::new(mon.x + (mon.w as i32 - pw as i32) / 2, mon.bottom() - ph as i32, pw, ph)).unwrap();
    let mut geo = PxRect::default();
    eventually("dock configuré et dessiné", || {
        geo = backend.window_geometry(win).unwrap_or_default();
        (geo.w, geo.h) == (pw, ph) && main_frames.load(Ordering::SeqCst) > 0
    });
    let (dx, dy) = ((geo.x as f32 / scale).round(), (geo.y as f32 / scale).round()); // origine logique du dock
    let dock_center = (geo.x + pw as i32 / 2, geo.y + ph as i32 / 2);

    // ── 1. Popup sans grab : ancré à une « icône » (100,0,48,60), s'ouvre AU-DESSUS d'une barre en bas ─────────
    let (pop_closed, pop_cb) = counter();
    let pop_frames = Arc::new(AtomicUsize::new(0));
    // Sans clic préalable, `grab` doit être refusé (aucun numéro de série valide).
    assert!(
        host.open_popup(PopupOptions { anchor_rect: (100, 0, 48, 60), size: (160, 100), grab: true, on_close: None }, solid(GREEN, Arc::new(AtomicUsize::new(0)))).is_err(),
        "grab sans clic préalable doit échouer"
    );
    let popup = host.open_popup(PopupOptions { anchor_rect: (100, 0, 48, 60), size: (160, 100), grab: false, on_close: Some(pop_cb) }, solid(GREEN, pop_frames.clone())).expect("popup");
    assert!(popup.is_open());
    // Position attendue (points) : centré sur l'ancre (x = dx+124), bas du popup = haut du dock.
    let (pl, pt) = (dx + 124.0 - 80.0, dy - 100.0);
    let (pcx, pcy) = (phys(pl + 80.0), phys(pt + 50.0));
    let shot = shot_where("popup vert au-dessus du dock", |s| near(px(s, pcx, pcy), GREEN));
    assert!(pop_frames.load(Ordering::SeqCst) > 0);
    assert!(near(px(&shot, dock_center.0, dock_center.1), RED), "le dock reste visible sous le popup");
    assert!(near(px(&shot, phys(pl + 2.0), phys(pt + 2.0)), GREEN) && near(px(&shot, phys(pl + 158.0), phys(pt + 98.0)), GREEN), "coins du popup peints (taille exacte)");
    assert!(!near(px(&shot, phys(pl - 4.0), pcy), GREEN) && !near(px(&shot, pcx, phys(pt - 4.0)), GREEN), "pas de vert hors du popup");
    popup.close();
    eventually("popup fermé", || !popup.is_open());
    assert_eq!(pop_closed.load(Ordering::SeqCst), 1, "on_close appelé une fois");
    shot_where("popup disparu", |s| !near(px(s, pcx, pcy), GREEN) && near(px(s, dock_center.0, dock_center.1), RED));
    popup.close(); // idempotent
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(pop_closed.load(Ordering::SeqCst), 1);

    // ── 2. Popup avec grab : un clic hors du popup le ferme (le dock n'a pas de focus clavier) ─────────────────
    let mut vp = Vp::new((mon.w, mon.h));
    eventually("survol du dock", || {
        vp.move_to(dock_center.0, dock_center.1);
        std::thread::sleep(Duration::from_millis(60));
        true
    });
    vp.button(true); // clic sur le dock : fournit le numéro de série exigé par `xdg_popup.grab`
    vp.button(false);
    std::thread::sleep(Duration::from_millis(200));
    let (grab_closed, grab_cb) = counter();
    let grabbed =
        host.open_popup(PopupOptions { anchor_rect: (100, 0, 48, 60), size: (160, 100), grab: true, on_close: Some(grab_cb) }, solid(GREEN, Arc::new(AtomicUsize::new(0)))).expect("popup avec grab");
    shot_where("popup grab visible", |s| near(px(s, pcx, pcy), GREEN));
    vp.move_to(300, 300); // arrière-plan vide, loin du popup
    vp.button(true);
    vp.button(false);
    eventually("popup fermé par clic extérieur (popup_done)", || !grabbed.is_open());
    assert_eq!(grab_closed.load(Ordering::SeqCst), 1);
    shot_where("popup grab disparu", |s| !near(px(s, pcx, pcy), GREEN));

    // ── 3. Overlay du lanceur : plein écran, clavier exclusif (touches + Échap), détruit à la fermeture ─────────
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let (ov_closed, ov_cb) = counter();
    let ov_frames = Arc::new(AtomicUsize::new(0));
    let (log_ui, ovf) = (log.clone(), ov_frames.clone());
    let overlay = host
        .open_overlay(OverlayOptions { output: None, on_close: Some(ov_cb) }, move |ctx, _| {
            ovf.fetch_add(1, Ordering::SeqCst);
            ctx.layer_painter(egui::LayerId::background()).rect_filled(ctx.content_rect(), 0.0, egui::Color32::from_rgb(BLUE[0], BLUE[1], BLUE[2]));
            ctx.input(|i| {
                for e in &i.events {
                    match e {
                        egui::Event::Key { key, pressed: true, .. } => log_ui.lock().unwrap().push(format!("key:{key:?}")),
                        egui::Event::Text(t) => log_ui.lock().unwrap().push(format!("text:{t}")),
                        _ => {}
                    }
                }
            });
        })
        .expect("overlay");
    let shot = shot_where("overlay bleu plein écran", |s| near(px(s, 5, 5), BLUE) && near(px(s, 1914, 1074), BLUE));
    assert!(near(px(&shot, dock_center.0, dock_center.1), BLUE), "l'overlay recouvre le dock (couche overlay)");
    assert!(ov_frames.load(Ordering::SeqCst) > 0);
    // Clavier virtuel : la frappe et Échap arrivent à egui (focus exclusif, keymap xkb du compositeur).
    assert!(Command::new("wtype").arg("a").status().expect("wtype").success());
    eventually("touche 'a' reçue par egui", || {
        let l = log.lock().unwrap();
        l.iter().any(|e| e == "text:a") && l.iter().any(|e| e == "key:A")
    });
    assert!(Command::new("wtype").args(["-k", "Escape"]).status().expect("wtype").success());
    eventually("Échap reçu par egui", || log.lock().unwrap().iter().any(|e| e == "key:Escape"));
    assert!(overlay.is_open(), "l'overlay ne se ferme pas seul : c'est à l'application de le faire");
    overlay.close();
    eventually("overlay fermé", || !overlay.is_open());
    assert_eq!(ov_closed.load(Ordering::SeqCst), 1);
    shot_where("overlay détruit, dock de nouveau visible", |s| !near(px(s, 5, 5), BLUE) && near(px(s, dock_center.0, dock_center.1), RED));

    // ── 4. Fenêtre xdg_toplevel : app_id « dockcraft », exclue des snapshots ───────────────────────────────────
    for round in 0..2 {
        let (tl_closed, tl_cb) = counter();
        let tl_frames = Arc::new(AtomicUsize::new(0));
        let prefs =
            host.open_toplevel(ToplevelOptions { title: "Préférences".into(), size: (400, 300), on_close: Some(tl_cb), ..Default::default() }, solid(MAGENTA, tl_frames.clone())).expect("toplevel");
        eventually("fenêtre dockcraft mappée", || sway_tree().contains("\"app_id\": \"dockcraft\""));
        let shot = shot_where("préférences dessinées", |s| count_near(s, MAGENTA) > 5000);
        assert!(count_near(&shot, MAGENTA) > 5000 && tl_frames.load(Ordering::SeqCst) > 0);
        let snap = backend.snapshot().unwrap();
        assert!(snap.windows.iter().all(|w| !w.wm_class.as_deref().is_some_and(|c| c.starts_with("dockcraft"))), "fenêtre dockcraft exclue des snapshots : {:?}", snap.windows);
        if round == 0 {
            prefs.close(); // fermeture par l'application
        } else {
            // Fermeture demandée par le compositeur (`xdg_toplevel.close`, ex. Alt+F4).
            assert!(Command::new("swaymsg").arg("[app_id=\"dockcraft\"] kill").status().expect("swaymsg").success());
        }
        eventually("fenêtre fermée", || !prefs.is_open());
        assert_eq!(tl_closed.load(Ordering::SeqCst), 1, "on_close (round {round})");
        eventually("fenêtre disparue du compositeur", || !sway_tree().contains("\"app_id\": \"dockcraft\""));
    }

    // ── 5. Glisser-déposer entrant (`text/uri-list`) sur la surface du dock ──────────────────────────────────
    let dir = std::env::temp_dir().join(format!("dockcraft-dnd-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("dossier")).unwrap();
    std::fs::write(dir.join("a b.txt"), "x").unwrap();
    let enc = |p: &std::path::Path| format!("file://{}", p.to_str().unwrap().replace(' ', "%20"));
    let uris = format!("# liste de test\r\n{}\r\n{}\r\n", enc(&dir.join("a b.txt")), enc(&dir.join("dossier")));
    let src = DndSource::spawn(uris);
    eventually("fenêtre source mappée", || sway_tree().contains("\"app_id\": \"dnd-src\""));
    std::thread::sleep(Duration::from_millis(400));
    let rel = (pw as f32 / 2.0 / scale, ph as f32 / 2.0 / scale); // centre du dock en points locaux
    let drag_to = |vp: &mut Vp, x: i32, y: i32| {
        vp.move_to(x, y);
        std::thread::sleep(Duration::from_millis(80));
    };
    // Drag n° 1 : on survole le dock puis on repart sans déposer → survol signalé puis annulé, aucun dépôt.
    drag_to(&mut vp, 300, 300);
    vp.button(true); // appui sur la fenêtre source : elle démarre le drag
    std::thread::sleep(Duration::from_millis(300));
    drag_to(&mut vp, dock_center.0, dock_center.1);
    eventually("survol du dépôt signalé", || dnd.lock().unwrap().hovered);
    drag_to(&mut vp, 300, 300);
    eventually("fin du survol (DragLeft)", || !dnd.lock().unwrap().hovered);
    vp.button(false);
    std::thread::sleep(Duration::from_millis(300));
    assert!(dnd.lock().unwrap().dropped.is_empty(), "pas de dépôt tant qu'on n'a pas relâché sur le dock");
    // Drag n° 2 : dépôt sur le dock.
    drag_to(&mut vp, 300, 300);
    vp.button(true);
    std::thread::sleep(Duration::from_millis(300));
    drag_to(&mut vp, dock_center.0, dock_center.1);
    eventually("survol avant dépôt", || dnd.lock().unwrap().hovered);
    {
        let h = dnd.lock().unwrap().hover_at.expect("position de survol");
        assert!((h.x - rel.0).abs() < 2.0 && (h.y - rel.1).abs() < 2.0, "position de survol locale en points : {h:?} (attendu ≈ {rel:?})");
    }
    vp.button(false); // dépôt
    eventually("fichiers déposés reçus par egui", || dnd.lock().unwrap().dropped.len() == 2);
    {
        let d = dnd.lock().unwrap();
        assert_eq!(d.dropped, vec![dir.join("a b.txt"), dir.join("dossier")], "chemins décodés des URI file:// (espace %20 compris)");
        let at = d.at.expect("position du dépôt");
        assert!((at.x - rel.0).abs() < 2.0 && (at.y - rel.1).abs() < 2.0, "position du dépôt locale en points : {at:?} (attendu ≈ {rel:?})");
    }
    eventually("la source a écrit la liste", || src.sent.load(Ordering::SeqCst));
    eventually("transfert terminé côté source (dnd_finished)", || src.finished.load(Ordering::SeqCst));
    assert!(!dnd.lock().unwrap().hovered, "plus de survol après le dépôt");
    drop(src);
    let _ = std::fs::remove_dir_all(&dir);

    // ── 6. Repos : ni redessin ni CPU sans événement ni animation ───────────────────────────────────────────────
    // Dock + popup + overlay + fenêtre ouverts en même temps, pointeur immobile : aucune surface ne doit se redessiner
    // et le processus (threads backend et hôte compris) ne doit consommer quasiment aucun CPU.
    let (fa, fb, fc) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let popup = host.open_popup(PopupOptions { anchor_rect: (100, 0, 48, 60), size: (160, 100), grab: false, on_close: None }, solid(GREEN, fa.clone())).expect("popup de repos");
    let prefs = host.open_toplevel(ToplevelOptions { title: "Repos".into(), size: (400, 300), ..Default::default() }, solid(MAGENTA, fb.clone())).expect("fenêtre de repos");
    let overlay = host.open_overlay(OverlayOptions { on_close: None, ..Default::default() }, solid(BLUE, fc.clone())).expect("overlay de repos");
    eventually("les trois surfaces ont dessiné", || [&fa, &fb, &fc].iter().all(|f| f.load(Ordering::SeqCst) > 0));
    std::thread::sleep(Duration::from_millis(800)); // laisse finir configure / échelle / curseur
    let count = || [&main_frames, &fa, &fb, &fc].map(|f| f.load(Ordering::SeqCst));
    let (before, cpu0) = (count(), cpu_ticks());
    std::thread::sleep(Duration::from_secs(3));
    let (after, cpu1) = (count(), cpu_ticks());
    assert_eq!(after, before, "redessin au repos (dock, popup, fenêtre, overlay) : {before:?} -> {after:?}");
    let busy = cpu1 - cpu0; // en ticks de 10 ms
    println!("REPOS frames=0 cpu={}ms/3s (4 surfaces ouvertes)", busy * 10);
    assert!(busy <= 5, "CPU au repos trop élevé : {} ms en 3 s", busy * 10);
    for h in [&overlay, &prefs, &popup] {
        h.close();
    }
    eventually("surfaces de repos fermées", || !popup.is_open() && !prefs.is_open() && !overlay.is_open());

    // Le dock a survécu à toutes ces ouvertures/fermetures.
    // Le curseur est dessiné par le compositeur : on l'écarte du dock avant de contrôler ses pixels.
    vp.move_to(300, 300);
    shot_where("dock intact", |s| near(px(s, dock_center.0, dock_center.1), RED) && near(px(s, geo.x + 3, geo.y + 3), RED));
    let _ = Kill; // (type importé pour les tests voisins)
    host.stop();
}
