//! Rendu réel egui → wgpu (Vulkan logiciel lavapipe) → surface layer-shell, vérifié par capture (`grim`).
//! Lancer via `scripts/host-smoke.sh` (sway headless + lavapipe + grim). Sans `WAYLAND_DISPLAY` : ignoré.
use std::{
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use dockcraft_core::{DockPosition, PxRect};
use dockcraft_layer_host::{HostKeyboard, HostOptions, LayerHost};
use dockcraft_platform::{BackendEvent, DesktopBackend, DesktopIndex, wayland::WaylandBackend};

use smithay_client_toolkit::reexports::{
    client::{
        Connection, Dispatch, QueueHandle,
        globals::{GlobalListContents, registry_queue_init},
        protocol::{wl_pointer, wl_registry},
    },
    protocols_wlr::virtual_pointer::v1::client::{zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1},
};

/// Pointeur virtuel (wlroots) : donne un `wl_pointer` au seat d'un sway headless, qui n'a aucun périphérique.
struct Vp {
    conn: Connection,
    ptr: ZwlrVirtualPointerV1,
    ext: (u32, u32),
    t: u32,
}
struct VpState;
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for VpState {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ZwlrVirtualPointerManagerV1, ()> for VpState {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerManagerV1,
        _: <ZwlrVirtualPointerManagerV1 as smithay_client_toolkit::reexports::client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ZwlrVirtualPointerV1, ()> for VpState {
    fn event(_: &mut Self, _: &ZwlrVirtualPointerV1, _: <ZwlrVirtualPointerV1 as smithay_client_toolkit::reexports::client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Vp {
    fn new(ext: (u32, u32)) -> Self {
        let conn = Connection::connect_to_env().expect("connexion pointeur virtuel");
        let (globals, mut q) = registry_queue_init::<VpState>(&conn).unwrap();
        let qh = q.handle();
        let mgr = globals.bind::<ZwlrVirtualPointerManagerV1, _, _>(&qh, 1..=2, ()).expect("zwlr_virtual_pointer_manager_v1");
        let ptr = mgr.create_virtual_pointer(None, &qh, ());
        q.roundtrip(&mut VpState).unwrap();
        Self { conn, ptr, ext, t: 1 }
    }
    fn tick(&mut self) -> u32 {
        self.t += 10;
        self.t
    }
    fn move_to(&mut self, x: i32, y: i32) {
        let t = self.tick();
        self.ptr.motion_absolute(t, x as u32, y as u32, self.ext.0, self.ext.1);
        self.ptr.frame();
        self.conn.flush().unwrap();
    }
    fn button(&mut self, pressed: bool) {
        let t = self.tick();
        let st = if pressed { wl_pointer::ButtonState::Pressed } else { wl_pointer::ButtonState::Released };
        self.ptr.button(t, 0x110, st);
        self.ptr.frame();
        self.conn.flush().unwrap();
    }
    fn scroll_down(&mut self, v: f64) {
        let t = self.tick();
        self.ptr.axis(t, wl_pointer::Axis::VerticalScroll, v);
        self.ptr.frame();
        self.conn.flush().unwrap();
    }
}

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Modificateurs vus par egui : ((Maj, Ctrl) courants, (Maj, Ctrl) portés par le dernier clic).
type SeenMods = ((bool, bool), (Option<bool>, Option<bool>));

const RED: [u8; 3] = [200, 30, 30];

/// Capture plein écran en PPM (P6) → (largeur, hauteur, pixels RGB).
fn screenshot() -> (usize, usize, Vec<u8>) {
    let out = Command::new("grim").args(["-t", "ppm", "-"]).output().expect("grim");
    assert!(out.status.success(), "grim a échoué : {}", String::from_utf8_lossy(&out.stderr));
    let d = out.stdout;
    let mut pos = 0;
    let mut tok = || {
        while d[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let s = pos;
        while !d[pos].is_ascii_whitespace() {
            pos += 1;
        }
        String::from_utf8_lossy(&d[s..pos]).to_string()
    };
    assert_eq!(tok(), "P6");
    let (w, h): (usize, usize) = (tok().parse().unwrap(), tok().parse().unwrap());
    let _max = tok();
    pos += 1;
    (w, h, d[pos..].to_vec())
}

fn px(img: &(usize, usize, Vec<u8>), x: i32, y: i32) -> [u8; 3] {
    let i = (y as usize * img.0 + x as usize) * 3;
    [img.2[i], img.2[i + 1], img.2[i + 2]]
}

fn near(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(&b).all(|(x, y)| x.abs_diff(*y) <= 6)
}

#[test]
fn egui_renders_into_layer_surface() {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!("WAYLAND_DISPLAY absent : test ignoré");
        return;
    }
    let backend = WaylandBackend::connect(Arc::new(DesktopIndex::from_dirs(vec![]))).expect("connexion");
    // Échelle de la sortie (script `host-smoke.sh`, 1.0 par défaut) ; écran physique attendu : 1920×1080.
    let scale: f32 = std::env::var("OUTPUT_SCALE").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
    let (pw, ph) = dockcraft_platform::wayland::buffer_size((400, 60), scale); // dock logique 400×60

    let frames = Arc::new(AtomicUsize::new(0));
    let f = frames.clone();
    // Ce que l'UI a observé : position, clics et molette (rempli dans le callback egui).
    let seen = Arc::new(std::sync::Mutex::new((None::<egui::Pos2>, 0usize, 0.0f32)));
    let seen_ui = seen.clone();
    // Modificateurs vus par egui : (Maj, Ctrl) courants, et (Maj, Ctrl) portés par le dernier clic.
    let km = Arc::new(std::sync::Mutex::new(((false, false), (None::<bool>, None::<bool>))));
    let km_ui = km.clone();
    let ppp = Arc::new(std::sync::Mutex::new(0.0f32));
    let ppp_ui = ppp.clone();
    // `OnDemand` : le dock prend le focus clavier au clic, seule façon de recevoir les modificateurs.
    let host = LayerHost::spawn(HostOptions { keyboard: HostKeyboard::OnDemand, ..Default::default() }, move |ctx, info| {
        f.fetch_add(1, Ordering::SeqCst);
        assert!(info.pixels_per_point >= 1.0);
        *ppp_ui.lock().unwrap() = info.pixels_per_point;
        // Curseur demandé par l'UI : main sous 200 px physiques, texte au-delà (lu par l'hôte dans `platform_output`).
        let hand = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| p.x * info.pixels_per_point < 200.0);
        ctx.set_cursor_icon(if hand { egui::CursorIcon::PointingHand } else { egui::CursorIcon::Text });
        ctx.input(|i| {
            let mut k = km_ui.lock().unwrap();
            k.0 = (i.modifiers.shift, i.modifiers.ctrl);
            for e in &i.events {
                if let egui::Event::PointerButton { pressed: true, modifiers, .. } = e {
                    k.1 = (Some(modifiers.shift), Some(modifiers.ctrl));
                }
            }
        });
        ctx.input(|i| {
            let mut s = seen_ui.lock().unwrap();
            s.0 = i.pointer.hover_pos();
            s.1 += i.pointer.primary_pressed() as usize;
            for e in &i.events {
                if let egui::Event::MouseWheel { delta, .. } = e {
                    s.2 += delta.y;
                }
            }
        });
        ctx.layer_painter(egui::LayerId::background()).rect_filled(ctx.content_rect(), 0.0, egui::Color32::from_rgb(RED[0], RED[1], RED[2]));
    })
    .expect("hôte");
    let win = host.native_window_id();

    backend.setup_dock_window(win, DockPosition::Bottom).unwrap();
    // L'échelle fractionnaire arrive par événement : on attend que l'écran physique soit celui du mode (1920×1080).
    let t = Instant::now();
    let mon = loop {
        let m = backend.screen_info().unwrap().primary().rect;
        if (m.w, m.h) == (1920, 1080) {
            break m;
        }
        assert!(t.elapsed() < Duration::from_secs(5), "écran physique jamais cohérent : {m:?} (échelle {scale})");
        std::thread::sleep(Duration::from_millis(30));
    };
    let want = PxRect::new(mon.x + (mon.w as i32 - pw as i32) / 2, mon.bottom() - ph as i32, pw, ph);
    backend.place_window(win, want).unwrap();

    let t0 = Instant::now();
    let geo = loop {
        if let Ok(g) = backend.window_geometry(win)
            && (g.w, g.h) == (pw, ph)
            && frames.load(Ordering::SeqCst) > 0
        {
            break g;
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "pas de rendu à la bonne taille (frames = {})", frames.load(Ordering::SeqCst));
        std::thread::sleep(Duration::from_millis(50));
    };
    std::thread::sleep(Duration::from_millis(500)); // laisse le compositeur afficher le dernier buffer
    host.request_repaint();
    std::thread::sleep(Duration::from_millis(500));

    let shot = screenshot();
    assert!((*ppp.lock().unwrap() - scale).abs() < 0.01, "pixels_per_point = {} (attendu {scale})", ppp.lock().unwrap());
    assert_eq!((shot.0, shot.1), (1920, 1080), "capture à la résolution physique");
    let (cx, cy) = (geo.x + pw as i32 / 2, geo.y + ph as i32 / 2);
    assert!(near(px(&shot, cx, cy), RED), "centre du dock = {:?} (attendu rouge) ; géométrie {geo:?}", px(&shot, cx, cy));
    // Bords au pixel près : un viewport mal réglé ferait déborder ou rétrécir la zone rouge.
    assert!(near(px(&shot, geo.x + 1, geo.bottom() - 2), RED), "coin bas-gauche peint");
    assert!(near(px(&shot, geo.right() - 2, geo.y + 1), RED), "coin haut-droit peint");
    assert!(!near(px(&shot, geo.right() + 2, cy), RED), "à droite du dock : pas de rouge");
    assert!(!near(px(&shot, cx, geo.y - 10), RED), "au-dessus du dock : pas de rouge");
    assert!(!near(px(&shot, geo.x - 10, cy), RED), "à gauche du dock : pas de rouge");

    // ── set_rectangle : repère exact (local à la surface, unités LOGIQUES, `wp_viewport` actif si fractionnaire) ──
    let (etx, erx) = std::sync::mpsc::channel();
    backend.start_event_stream(etx, Arc::new(|| {})).unwrap();
    let _foot = Kill(Command::new("foot").arg("--app-id=smoke-test").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("foot"));
    let id = {
        let end = Instant::now() + Duration::from_secs(8);
        loop {
            let left = end.checked_duration_since(Instant::now()).expect("fenêtre foot jamais apparue");
            if let Ok(BackendEvent::Snapshot(sn)) = erx.recv_timeout(left)
                && let Some(w) = sn.windows.iter().find(|w| w.wm_class.as_deref() == Some("smoke-test"))
            {
                break w.id;
            }
        }
    };
    // Rectangle d'icône en pixels PHYSIQUES absolus ; attendu : (offset / échelle) arrondi, local à la surface.
    let r = |v: f64| (v / scale as f64).round() as i32;
    println!("EXPECT_SET_RECTANGLE {} {} {} {}", r(30.0), r(12.0), r(90.0), r(60.0));
    backend.set_window_icon_geometry(id, win, PxRect::new(geo.x + 30, geo.y + 12, 90, 60)).expect("set_window_icon_geometry");
    std::thread::sleep(Duration::from_millis(200));

    // ── Entrée : pointeur, clic, molette ────────────────────────────────────────────────────────
    let mut vp = Vp::new((mon.w, mon.h));
    let wait = |what: &str, cond: &mut dyn FnMut() -> bool| {
        let t = Instant::now();
        while !cond() {
            assert!(t.elapsed() < Duration::from_secs(5), "timeout : {what} ({:?})", seen.lock().unwrap());
            std::thread::sleep(Duration::from_millis(30));
        }
    };
    // Le seat gagne sa capacité « pointeur » quand le périphérique virtuel apparaît : on bouge jusqu'à l'entrée.
    wait("survol du dock", &mut || {
        vp.move_to(geo.x + 120, geo.y + 24);
        std::thread::sleep(Duration::from_millis(60));
        seen.lock().unwrap().0.is_some_and(|p| (p.x - 120.0 / scale).abs() < 2.0 && (p.y - 24.0 / scale).abs() < 2.0)
    });
    vp.button(true);
    wait("clic", &mut || seen.lock().unwrap().1 >= 1);
    vp.button(false);
    vp.scroll_down(15.0);
    wait("molette", &mut || seen.lock().unwrap().2 != 0.0);
    assert!(seen.lock().unwrap().2 < 0.0, "molette vers le bas ⇒ delta.y < 0 (convention egui) : {:?}", seen.lock().unwrap());
    // Curseur « texte » : second déplacement, au-delà de 200 px (le script vérifie les requêtes du protocole).
    wait("déplacement à droite", &mut || {
        vp.move_to(geo.x + 300, geo.y + 24);
        std::thread::sleep(Duration::from_millis(60));
        seen.lock().unwrap().0.is_some_and(|p| (p.x - 300.0 / scale).abs() < 2.0)
    });
    std::thread::sleep(Duration::from_millis(300));
    // ── Modificateurs clavier (clavier virtuel `wtype`, focus pris au clic) ─────────────────────────
    vp.move_to(geo.x + 120, geo.y + 24);
    vp.button(true); // clic : le dock prend le focus clavier (OnDemand)
    vp.button(false);
    std::thread::sleep(Duration::from_millis(300));
    for (name, is_shift) in [("shift", true), ("ctrl", false)] {
        let mut keys = Kill(Command::new("wtype").args(["-M", name, "-s", "2500", "-m", name]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("wtype"));
        let held = |km: &std::sync::Mutex<SeenMods>| {
            let k = km.lock().unwrap();
            if is_shift { k.0.0 } else { k.0.1 }
        };
        wait(&format!("{name} maintenu vu par egui"), &mut || held(&km));
        // Un clic PENDANT que la touche est maintenue porte le modificateur.
        vp.button(true);
        vp.button(false);
        wait(&format!("clic avec {name}"), &mut || {
            let k = km.lock().unwrap();
            if is_shift { k.1.0 == Some(true) } else { k.1.1 == Some(true) }
        });
        assert!(km.lock().unwrap().0.0 == is_shift && km.lock().unwrap().0.1 == !is_shift, "un seul modificateur à la fois : {:?}", km.lock().unwrap());
        let _ = keys.0.wait(); // wtype relâche la touche à la fin
        wait(&format!("{name} relâché vu par egui"), &mut || !held(&km));
    }
    vp.move_to(geo.x + 120, geo.y - 100); // hors du dock
    wait("sortie du dock", &mut || seen.lock().unwrap().0.is_none());

    // ── Région d'entrée : rectangles en pixels physiques LOCAUX à la surface, divisés par l'échelle ──────────
    // Zone cliquable = moitié gauche, sous une bande de 12 px (y local > 0) : un `wl_region.add` mal repéré (origine
    // soustraite) donnerait un `y` négatif et rendrait le dock incliquable ; mal mis à l'échelle, une zone décalée.
    let half = pw / 2;
    backend.set_input_region(win, Some(&[PxRect::new(0, 12, half, ph - 12)])).expect("région d'entrée");
    let l = |v: f64| v / scale as f64;
    println!("EXPECT_INPUT_REGION {} {} {} {}", 0, l(12.0).floor() as i32, l(half as f64).ceil() as i32, l(ph as f64).ceil() as i32 - l(12.0).floor() as i32);
    std::thread::sleep(Duration::from_millis(200));
    let (y_in, y_top) = (geo.y + ph as i32 - 8, geo.y + 4);
    wait("survol dans la zone cliquable", &mut || {
        vp.move_to(geo.x + half as i32 / 2, y_in);
        std::thread::sleep(Duration::from_millis(60));
        seen.lock().unwrap().0.is_some()
    });
    wait("moitié droite non cliquable (le clic passe au travers)", &mut || {
        vp.move_to(geo.x + half as i32 + half as i32 / 2, y_in);
        std::thread::sleep(Duration::from_millis(60));
        seen.lock().unwrap().0.is_none()
    });
    wait("bande haute (y local < 12 px) non cliquable", &mut || {
        vp.move_to(geo.x + 20, y_top);
        std::thread::sleep(Duration::from_millis(60));
        seen.lock().unwrap().0.is_none()
    });
    backend.set_input_region(win, None).expect("région d'entrée réinitialisée");
    wait("moitié droite de nouveau cliquable après `None`", &mut || {
        vp.move_to(geo.x + half as i32 + half as i32 / 2, y_in);
        std::thread::sleep(Duration::from_millis(60));
        seen.lock().unwrap().0.is_some()
    });
    host.stop();
}
