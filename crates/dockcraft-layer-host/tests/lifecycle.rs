//! Cycle de vie du binaire `dockcraft` sous Wayland : sortie débranchée, compositeur tué, GPU inutilisable.
//! Chaque test lance son propre sway headless (dossier d'exécution privé) : aucun script n'est nécessaire.
//! Ignoré sans `sway`, `swaymsg`, `grim` et Vulkan logiciel (lavapipe).
mod common;

use std::{
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::{Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};

use common::{Kill, Vp};
use dockcraft_core::ipc::{self, transport};
use smithay_client_toolkit::reexports::client::Connection;

const LAVAPIPE: &str = "/usr/share/vulkan/icd.d/lvp_icd.json";

/// Un compositeur à la fois : les délais restent tenables sur une petite machine de CI.
static SERIAL: Mutex<()> = Mutex::new(());

fn prerequisites() -> Option<MutexGuard<'static, ()>> {
    let has = |bin: &str| Command::new(bin).arg("--version").output().is_ok();
    if !["sway", "swaymsg"].into_iter().all(has) || Command::new("grim").arg("-h").output().is_err() || !Path::new(LAVAPIPE).exists() {
        eprintln!("sway, grim ou lavapipe absent : test ignoré");
        return None;
    }
    Some(SERIAL.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Le binaire du même profil que ce test, (re)construit : `cargo test -p dockcraft-layer-host` ne le fait pas.
fn dockcraft_bin() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let exe = std::env::current_exe().unwrap();
        let profile_dir = exe.ancestors().nth(2).unwrap(); // target/<profil>/deps/lifecycle-…
        let mut build = Command::new(env!("CARGO"));
        build.args(["build", "--locked", "-p", "dockcraft", "--features", "wayland", "--target-dir"]).arg(profile_dir.parent().unwrap());
        if profile_dir.ends_with("release") {
            build.arg("--release");
        }
        assert!(build.status().expect("cargo build").success(), "construction de dockcraft");
        profile_dir.join("dockcraft")
    })
}

/// PPM `P6` → (largeur, hauteur, pixels RGB). La taille dépend de la sortie (`create_output` : 1920×1080).
fn pixels(ppm: &[u8]) -> (usize, usize, &[u8]) {
    let mut words = ppm[..32].split(u8::is_ascii_whitespace).skip(1).map(|w| std::str::from_utf8(w).unwrap().parse::<usize>().unwrap());
    let (w, h) = (words.next().unwrap(), words.next().unwrap());
    (w, h, &ppm[ppm.len() - w * h * 3..])
}

fn eventually(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(20), "délai dépassé : {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Session isolée : dossier d'exécution, `HOME` et compositeur.
struct Session {
    dir: PathBuf,
    sway: Kill,
    display: String,
    swaysock: PathBuf,
}

impl Session {
    fn new(name: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("dockcraft-lifecycle-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(dir.join("sway.conf"), "output HEADLESS-1 resolution 1280x720 scale 1\n").unwrap();
        let (sway, display, swaysock) = Self::start_sway(&dir);
        Self { dir, sway, display, swaysock }
    }

    fn start_sway(dir: &Path) -> (Kill, String, PathBuf) {
        let sockets = |prefix: &str| -> Vec<String> {
            std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with(prefix) && !n.ends_with(".lock")).collect()
        };
        // Un compositeur tué laisse ses sockets, et le suivant reprend le même nom : on les efface avant.
        for name in sockets("wayland-").into_iter().chain(sockets("sway-ipc.")) {
            std::fs::remove_file(dir.join(name)).unwrap();
        }
        let sway = Command::new("sway")
            .arg("-c")
            .arg(dir.join("sway.conf"))
            .env("XDG_RUNTIME_DIR", dir)
            .env("WLR_BACKENDS", "headless")
            .env("WLR_RENDERER", "pixman")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .env_remove("SWAYSOCK")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("sway");
        let sway = Kill(sway);
        let (mut display, mut ipc) = (None, None);
        eventually("sockets de sway", || {
            display = sockets("wayland-").pop();
            ipc = sockets("sway-ipc.").pop();
            display.is_some() && ipc.is_some()
        });
        (sway, display.unwrap(), dir.join(ipc.unwrap()))
    }

    fn restart_sway(&mut self) {
        (self.sway, self.display, self.swaysock) = Self::start_sway(&self.dir);
    }

    fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut c = Command::new(program);
        c.env("XDG_RUNTIME_DIR", &self.dir).env("WAYLAND_DISPLAY", &self.display).env("SWAYSOCK", &self.swaysock);
        c
    }

    fn swaymsg(&self, args: &[&str]) {
        assert!(self.command("swaymsg").args(args).stdout(Stdio::null()).status().expect("swaymsg").success(), "swaymsg {args:?}");
    }

    fn dock(&self, envs: &[(&str, &str)]) -> Kill {
        let log = std::fs::File::create(self.dir.join("dock.log")).unwrap();
        let mut c = self.command(dockcraft_bin());
        c.args(["--backend", "wayland"])
            .env("HOME", &self.dir)
            .env("XDG_CONFIG_HOME", self.dir.join("config"))
            .env("VK_ICD_FILENAMES", LAVAPIPE)
            .env_remove("DISPLAY")
            .env_remove("DOCKCRAFT_WGPU_BACKEND")
            .envs(envs.iter().copied())
            .stdout(log.try_clone().unwrap())
            .stderr(log);
        Kill(c.spawn().expect("dockcraft"))
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("dock.log")).unwrap_or_default()
    }

    fn socket(&self) -> PathBuf {
        self.dir.join("dockcraft.sock")
    }

    fn request(&self, cmd: &ipc::Command) -> bool {
        transport::request(&self.socket(), cmd, Duration::from_secs(3)).is_ok()
    }

    /// Capture de l'écran (PPM), ou `None` sans sortie.
    fn screenshot(&self) -> Option<Vec<u8>> {
        let out = self.command("grim").args(["-t", "ppm", "-"]).output().expect("grim");
        out.status.success().then_some(out.stdout)
    }

    /// Le dock est dessiné : le bas de l'écran, au centre, n'a pas la couleur du fond (prise en haut à gauche).
    fn dock_visible(&self) -> bool {
        let Some(shot) = self.screenshot() else { return false };
        let (w, h, px) = pixels(&shot);
        let at = |x: usize, y: usize| &px[(y * w + x) * 3..][..3];
        (h - 70..h - 10).any(|y| at(w / 2, y) != at(2, 2))
    }

    fn wait_running(&self) {
        eventually(&format!("dock affiché\n{}", self.log()), || self.request(&ipc::Command::State) && self.dock_visible());
    }

    fn wait_exit(&self, dock: &mut Kill) -> ExitStatus {
        let mut status = None;
        eventually(&format!("fin de dockcraft\n{}", self.log()), || {
            status = dock.0.try_wait().unwrap();
            status.is_some()
        });
        status.unwrap()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.sway.0.kill();
        let _ = self.sway.0.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn assert_alive(s: &Session, dock: &mut Kill) {
    std::thread::sleep(Duration::from_secs(1));
    assert!(dock.0.try_wait().unwrap().is_none(), "dockcraft s'est arrêté\n{}", s.log());
    assert!(s.request(&ipc::Command::State), "IPC muette\n{}", s.log());
}

#[test]
fn the_dock_moves_to_a_remaining_output() {
    let Some(_serial) = prerequisites() else { return };
    let s = Session::new("move");
    let mut dock = s.dock(&[]);
    s.wait_running();
    s.swaymsg(&["create_output"]);
    s.swaymsg(&["output", "HEADLESS-1", "unplug"]);
    assert_alive(&s, &mut dock);
    s.wait_running();
    assert!(s.request(&ipc::Command::Quit));
    assert!(s.wait_exit(&mut dock).success(), "`--quit` reste un succès\n{}", s.log());
}

#[test]
fn an_open_menu_does_not_break_the_recreation() {
    let Some(_serial) = prerequisites() else { return };
    let s = Session::new("menu");
    let mut dock = s.dock(&[]);
    s.wait_running();
    let above = || pixels(&s.screenshot().unwrap()).2[..1280 * 560 * 3].to_vec();
    let before = above();
    let socket = UnixStream::connect(s.dir.join(&s.display)).unwrap();
    let mut pointer = Vp::on(Connection::from_socket(socket).unwrap(), (1280, 720));
    eventually(&format!("menu contextuel ouvert\n{}", s.log()), || {
        pointer.move_to(640, 690);
        std::thread::sleep(Duration::from_millis(100));
        pointer.right_click();
        std::thread::sleep(Duration::from_millis(700));
        above() != before
    });
    s.swaymsg(&["create_output"]);
    s.swaymsg(&["output", "HEADLESS-1", "unplug"]);
    assert_alive(&s, &mut dock);
    s.wait_running();
}

#[test]
fn the_dock_waits_for_an_output() {
    let Some(_serial) = prerequisites() else { return };
    let s = Session::new("wait");
    let mut dock = s.dock(&[]);
    s.wait_running();
    s.swaymsg(&["output", "HEADLESS-1", "unplug"]);
    assert_alive(&s, &mut dock);
    s.swaymsg(&["create_output"]);
    s.wait_running();
    // Les commandes passent aussi pendant l'attente, sans aucune surface.
    s.swaymsg(&["output", "HEADLESS-2", "unplug"]);
    assert_alive(&s, &mut dock);
    assert!(s.request(&ipc::Command::Quit));
    assert!(s.wait_exit(&mut dock).success(), "{}", s.log());
}

fn killed_compositor(api: &str) {
    let Some(_serial) = prerequisites() else { return };
    let mut s = Session::new(&format!("kill-{api}"));
    let mut dock = s.dock(&[("DOCKCRAFT_WGPU_BACKEND", api)]);
    s.wait_running();
    s.sway.0.kill().unwrap();
    s.sway.0.wait().unwrap();
    let status = s.wait_exit(&mut dock);
    assert_eq!(status.code(), Some(1), "{status}\n{}", s.log());
    assert!(UnixStream::connect(s.socket()).is_err(), "socket IPC encore tenu");
    // La relance n'est pas bloquée par le fichier orphelin.
    s.restart_sway();
    let _again = s.dock(&[("DOCKCRAFT_WGPU_BACKEND", api)]);
    s.wait_running();
}

#[test]
fn a_killed_compositor_is_an_error_with_vulkan() {
    killed_compositor("vulkan");
}

#[test]
fn a_killed_compositor_is_an_error_with_opengl() {
    killed_compositor("gl");
}

#[test]
fn a_fatal_gpu_error_is_not_a_success() {
    let Some(_serial) = prerequisites() else { return };
    let s = Session::new("gpu");
    let none = "/nonexistent.json";
    let mut dock = s.dock(&[("VK_ICD_FILENAMES", none), ("VK_DRIVER_FILES", none), ("__EGL_VENDOR_LIBRARY_FILENAMES", none)]);
    let status = s.wait_exit(&mut dock);
    assert_eq!(status.code(), Some(1), "{status}\n{}", s.log());
}
