//! `dockcraft` : sans option, lance le Dock ; avec `--pin/--unpin/--badge/--bounce/--reload/--state/--quit`,
//! envoie la commande JSON-RPC à l'instance en cours (socket Unix local) et affiche la réponse.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{path::PathBuf, time::Duration};

mod first_run;

use anyhow::{Context, Result, bail};
use clap::Parser;
use dockcraft_core::{Config, ipc::Command};
use dockcraft_platform::{AppIndex, create_backend, ipc_transport as transport};
use dockcraft_ui::RunArgs;
use tracing_subscriber::EnvFilter;

#[derive(Parser, Debug)]
#[command(name = "dockcraft", version, about = "Dock de bureau en Rust pur (Linux X11 en V1)")]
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
    /// Chemin de config.toml (défaut : ~/.config/dockcraft/config.toml).
    #[arg(long, value_name = "FICHIER")]
    config: Option<PathBuf>,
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

fn main() -> Result<()> {
    tracing_subscriber::fmt().with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("dockcraft=info,warn"))).init();
    let cli = Cli::parse();
    let socket = transport::default_socket_path();

    // Mode client : une commande vers l'instance en cours.
    if let Some(cmd) = cli.command()? {
        let reply = transport::request(&socket, &cmd, Duration::from_secs(3))?;
        println!("{}", serde_json::to_string_pretty(&reply)?);
        return Ok(());
    }

    // Mode serveur : le Dock lui-même.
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
    }
    let backend = create_backend(index.clone()).context("connexion au serveur d'affichage")?;
    tracing::info!("backend « {} », configuration {}", backend.name(), config_path.display());

    dockcraft_ui::run(RunArgs { config_path, config, backend, index, socket_path: Some(socket) })?;
    Ok(())
}
