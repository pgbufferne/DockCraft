//! `dockcraft` : sans option, lance le Dock ; avec `--pin/--unpin/--badge/--bounce/--reload/--state/--quit`,
//! envoie la commande JSON-RPC à l'instance en cours (socket Unix local) et affiche la réponse.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

mod first_run;
mod renderer;
#[cfg(all(target_os = "linux", feature = "wayland"))]
mod wayland_host;

use anyhow::{Context, Result, bail};
use clap::Parser;
use dockcraft_core::{Config, config::RenderBackend, ipc::Command};
use dockcraft_platform::{AppIndex, BackendChoice, create_backend_with, ipc_transport as transport};
use dockcraft_ui::{PrefsArgs, RunArgs};
use tracing_subscriber::EnvFilter;

#[derive(Parser, Debug)]
#[command(name = "dockcraft", version, about = "Dock de bureau en Rust pur (Linux X11 et Wayland, Windows)")]
struct Cli {
    /// Épingle une application (ex. `firefox` ou `firefox.desktop` sous Linux, `Firefox.lnk` sous Windows).
    #[arg(long, value_name = "APP")]
    pin: Option<String>,
    /// Retire une application épinglée.
    #[arg(long, value_name = "APP")]
    unpin: Option<String>,
    /// Affiche une pastille de notification ; 0 la retire.
    #[arg(long, num_args = 2, value_names = ["APP", "COUNT"])]
    badge: Option<Vec<String>>,
    /// Fait rebondir l'icône d'une application.
    #[arg(long, value_name = "APP")]
    bounce: Option<String>,
    /// Relit config.toml.
    #[arg(long)]
    reload: bool,
    /// Affiche l'état du Dock en JSON.
    #[arg(long)]
    state: bool,
    /// Ferme l'instance en cours.
    #[arg(long)]
    quit: bool,
    /// Ouvre la fenêtre de préférences (onglet : appearance, position, windows, advanced).
    #[arg(long, value_name = "ONGLET", num_args = 0..=1, default_missing_value = "")]
    prefs: Option<String>,
    /// Interne : fenêtre de préférences autonome (lancée par le Dock sous Wayland, qui n'a qu'une surface).
    #[arg(long = "prefs-window", value_name = "ONGLET", num_args = 0..=1, default_missing_value = "", hide = true)]
    prefs_window: Option<String>,
    /// Chemin de config.toml (défaut : ~/.config/dockcraft/config.toml).
    #[arg(long, value_name = "FICHIER")]
    config: Option<PathBuf>,
    /// Backend de bureau : `auto` (défaut : Wayland si le compositeur annonce layer-shell et foreign-toplevel, sinon X11),
    /// `x11`, `wayland` ou `gnome` (pont GNOME Shell). Sans cette option, la variable `DOCKCRAFT_BACKEND` est lue.
    #[arg(long, value_name = "AUTO|X11|WAYLAND|GNOME", value_parser = parse_backend)]
    backend: Option<BackendChoice>,
    /// Moteur de rendu pour cette exécution : `glow` (léger) ou `wgpu` (dépannage). Sans cette option, celui de
    /// config.toml est utilisé. Sous Wayland, choisit l'API de wgpu : `glow` → OpenGL ES, `wgpu` → Vulkan, sans repli.
    #[arg(long, value_name = "MOTEUR")]
    renderer: Option<String>,
}

fn parse_backend(s: &str) -> Result<BackendChoice, String> {
    s.parse()
}

impl Cli {
    /// `None` : mode serveur (lancer le Dock).
    fn command(&self) -> Result<Option<Command>> {
        let mut cmds = Vec::new();
        if let Some(app) = &self.pin {
            cmds.push(Command::Pin { app: app.clone() });
        }
        if let Some(app) = &self.unpin {
            cmds.push(Command::Unpin { app: app.clone() });
        }
        if let Some(v) = &self.badge {
            let count = v[1].parse().with_context(|| format!("« {} » n'est pas un entier positif", v[1]))?;
            cmds.push(Command::Badge { app: v[0].clone(), count });
        }
        if let Some(app) = &self.bounce {
            cmds.push(Command::Bounce { app: app.clone() });
        }
        if self.reload {
            cmds.push(Command::Reload);
        }
        if self.state {
            cmds.push(Command::State);
        }
        if self.quit {
            cmds.push(Command::Quit);
        }
        if let Some(tab) = &self.prefs {
            cmds.push(Command::Prefs { tab: (!tab.is_empty()).then(|| tab.clone()) });
        }
        match cmds.len() {
            0 => Ok(None),
            1 => Ok(cmds.pop()),
            _ => bail!("une seule commande à la fois (--pin, --unpin, --badge, --bounce, --reload, --state, --prefs, --quit)"),
        }
    }
}

/// Sous Wayland, `--renderer` choisit l'API graphique par `DOCKCRAFT_WGPU_BACKEND`, lue par l'hôte layer-shell : modifier
/// `config.render.backend` le figerait dans config.toml à la première sauvegarde du Dock. La variable ne pouvant pas être
/// modifiée dans ce processus sans `unsafe`, on le remplace par une copie de lui-même qui la reçoit.
/// Ne retourne `Ok` que si la variable a déjà la bonne valeur (donc dans le processus relancé).
#[cfg(all(target_os = "linux", feature = "wayland"))]
fn force_wayland_api(renderer: RenderBackend) -> Result<()> {
    use std::os::unix::process::CommandExt;

    const VAR: &str = "DOCKCRAFT_WGPU_BACKEND";
    let api = match renderer {
        RenderBackend::Glow => "gl",
        RenderBackend::Wgpu => "vulkan",
    };
    if std::env::var_os(VAR).is_some_and(|v| v == api) {
        tracing::info!("API graphique imposée par --renderer : {VAR}={api} (prime sur render.backend)");
        return Ok(());
    }
    let exe = std::env::current_exe().context("chemin de l'exécutable")?;
    // `exec` ne retourne qu'en cas d'échec.
    let error = std::process::Command::new(exe).args(std::env::args_os().skip(1)).env(VAR, api).exec();
    Err(error).context("relance du Dock pour appliquer --renderer")
}

/// Un Dock répond-il déjà sur ce socket ? Évite de démarrer une seconde instance (autostart + lancement manuel, par exemple).
fn instance_running(socket: &Path) -> bool {
    transport::request(socket, &Command::State, Duration::from_millis(750)).is_ok()
}

fn main() -> Result<()> {
    // Sous Windows, l'exécutable n'a pas de console : avec des arguments (`--state`, `--help`…), on se rattache à celle du terminal.
    #[cfg(windows)]
    if std::env::args_os().len() > 1 {
        dockcraft_platform::attach_parent_console();
    }
    tracing_subscriber::fmt().with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("dockcraft=info,warn"))).init();
    let cli = Cli::parse();
    let socket = transport::default_socket_path();

    // Fenêtre de préférences autonome : ni instance unique, ni serveur d'affichage du Dock.
    if let Some(tab) = &cli.prefs_window {
        let config_path = cli.config.clone().unwrap_or_else(Config::default_path);
        let config = Config::load_or_default(&config_path).with_context(|| format!("lecture de {}", config_path.display()))?;
        let args = PrefsArgs { config_path, config, tab: (!tab.is_empty()).then(|| tab.clone()), socket_path: Some(socket) };
        return dockcraft_ui::run_prefs(args).map_err(Into::into);
    }

    // Mode client : une commande vers l'instance en cours.
    if let Some(cmd) = cli.command()? {
        let reply = transport::request(&socket, &cmd, Duration::from_secs(3))?;
        println!("{}", serde_json::to_string_pretty(&reply)?);
        return Ok(());
    }

    // Mode serveur : le Dock lui-même. Une seule instance par session : on le dit et on sort proprement,
    // avant de toucher à la configuration ou au serveur d'affichage.
    if instance_running(&socket) {
        tracing::info!("DockCraft est déjà en cours d'exécution ({}) : cette instance se termine", socket.display());
        return Ok(());
    }
    let backend_choice = cli.backend.unwrap_or_default();
    let custom_config = cli.config.clone();
    let forced_renderer = cli.renderer.as_deref().map(renderer::parse).transpose()?;
    let config_path = cli.config.unwrap_or_else(Config::default_path);
    let first_launch = first_run::is_first_run(&config_path);
    let mut config = Config::load_or_default(&config_path).with_context(|| format!("lecture de {}", config_path.display()))?;
    let index = AppIndex::load();
    if first_launch {
        // Pas encore de configuration : on épingle ce que le système désigne par défaut (navigateur, gestionnaire
        // de fichiers…), pas une liste figée qui ne conviendrait qu'à certaines distributions.
        let detected = first_run::default_pinned(&index);
        tracing::info!("premier lancement : applications épinglées {detected:?}");
        if !detected.is_empty() {
            config.pinned = detected;
        }
        // On crée le fichier tout de suite : le choix est figé (la détection ne rejoue pas à chaque lancement) et
        // « Ouvrir dans l'éditeur système », dans les réglages, a un fichier à ouvrir.
        if let Err(e) = config.save_atomic(&config_path) {
            tracing::warn!("création de {} impossible : {e}", config_path.display());
        }
    }
    let backend = create_backend_with(index.clone(), backend_choice).context("connexion au serveur d'affichage")?;

    // Session Wayland : le Dock est dessiné par `dockcraft-layer-host` (egui + wgpu dans une surface layer-shell), sans
    // eframe ni winit. Le repli automatique de glow vers wgpu ne s'applique donc pas.
    #[cfg(all(target_os = "linux", feature = "wayland"))]
    if backend.name() == "wayland" {
        if let Some(forced) = forced_renderer {
            force_wayland_api(forced)?;
        }
        tracing::info!("backend « wayland », rendu wgpu (layer-shell), configuration {}", config_path.display());
        return wayland_host::run(RunArgs { config_path, config, backend, index, socket_path: Some(socket) });
    }
    #[cfg(not(all(target_os = "linux", feature = "wayland")))]
    if backend.name() == "wayland" {
        bail!("ce binaire a été compilé sans la fonctionnalité `wayland` de dockcraft");
    }

    // Moteur de rendu : `--renderer` l'emporte, pour cette exécution seulement ; sinon c'est celui de la configuration.
    if let Some(forced) = forced_renderer {
        config.render.backend = forced;
    } else if config.render.backend == RenderBackend::Glow && renderer::previous_crash(&config_path) == Some(RenderBackend::Glow) {
        // Le démarrage précédent avec glow n'est jamais arrivé au bout (plantage du pilote OpenGL, par exemple).
        tracing::warn!("le démarrage précédent avec glow a échoué : passage à wgpu (réglable dans les réglages du Dock)");
        config.render.backend = RenderBackend::Wgpu;
        if let Err(e) = config.save_atomic(&config_path) {
            tracing::warn!("impossible d'enregistrer le choix de wgpu : {e}");
        }
    }
    let renderer_kind = config.render.backend;
    tracing::info!("backend « {} », rendu {}, configuration {}", backend.name(), renderer_kind.name(), config_path.display());

    // Tant que le Dock n'a pas tenu quelques secondes, un marqueur dit « démarrage en cours » : s'il reste là au
    // lancement suivant, c'est que le processus est mort pendant son démarrage.
    let _startup = renderer::StartupGuard::begin(&config_path, renderer_kind);

    // Le moteur de rendu ne se rejoue pas dans le même processus (winit n'accepte qu'une boucle d'événements) : en
    // cas d'échec de glow au démarrage, on enregistre wgpu puis on relance le Dock.
    let fallback_config = config.clone();
    let started = Instant::now();
    let args = RunArgs { config_path: config_path.clone(), config, backend, index, socket_path: Some(socket) };
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| dockcraft_ui::run(args))) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) if e.is_renderer_failure() && renderer::should_fall_back(forced_renderer, renderer_kind, started.elapsed()) => {
            tracing::warn!("échec du rendu {} au démarrage ({e}) : nouvel essai avec wgpu", renderer_kind.name());
            renderer::fall_back_to_wgpu(fallback_config, &config_path, custom_config.as_deref())
        }
        Ok(Err(e)) => Err(e.into()),
        Err(panic) if renderer::should_fall_back(forced_renderer, renderer_kind, started.elapsed()) => {
            tracing::warn!("panique du rendu {} au démarrage : nouvel essai avec wgpu", renderer_kind.name());
            drop(panic);
            renderer::fall_back_to_wgpu(fallback_config, &config_path, custom_config.as_deref())
        }
        Err(panic) => std::panic::resume_unwind(panic),
    }
}
