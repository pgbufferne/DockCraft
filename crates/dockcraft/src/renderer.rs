//! Choix et repli du moteur de rendu (glow par défaut, wgpu en secours).
//!
//! glow est nettement plus léger, mais dépend du pilote OpenGL : machine virtuelle, bureau à distance ou vieux
//! pilote peuvent l'empêcher de démarrer. Trois situations sont détectées au démarrage :
//!
//! * `dockcraft_ui::run` renvoie une erreur (contexte OpenGL impossible à créer, par exemple) ;
//! * le rendu panique (shaders refusés par un OpenGL trop ancien) ;
//! * le processus meurt pendant son démarrage (plantage du pilote) : un marqueur `startup.lock`, effacé après
//!   quelques secondes de vie ou à la sortie normale, reste alors sur le disque.
//!
//! Dans les trois cas, `wgpu` est enregistré dans `config.toml` (modifiable dans les réglages du Dock). Un rendu
//! qui s'affiche mal sans planter (rectangle noir) n'est pas détectable : `--renderer wgpu` sert à en sortir.

use std::{
    fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use dockcraft_core::{Config, config::RenderBackend};
use dockcraft_platform::launch;

/// Au-delà de ce délai, un marqueur encore présent signale un démarrage qui n'est pas allé au bout.
const HEALTHY_AFTER: Duration = Duration::from_secs(5);
/// Un marqueur plus récent que ça appartient probablement à un autre Dock en train de démarrer : on l'ignore.
const STALE_AFTER: Duration = Duration::from_secs(10);
/// Une erreur du rendu après ce délai n'est plus un problème de démarrage : pas de repli.
const STARTUP_WINDOW: Duration = Duration::from_secs(15);

/// Valeur de `--renderer`.
pub fn parse(name: &str) -> Result<RenderBackend> {
    match RenderBackend::from_name(name) {
        Some(backend) => Ok(backend),
        None => bail!("moteur de rendu inconnu « {name} » (glow ou wgpu)"),
    }
}

/// Faut-il retenter avec wgpu ? Seulement si glow a échoué au démarrage et que l'utilisateur n'a pas imposé son choix.
pub fn should_fall_back(forced: Option<RenderBackend>, used: RenderBackend, elapsed: Duration) -> bool {
    forced.is_none() && used == RenderBackend::Glow && elapsed < STARTUP_WINDOW
}

/// Enregistre wgpu dans la configuration et relance le Dock (détaché) ; le processus actuel peut alors se terminer.
pub fn fall_back_to_wgpu(mut config: Config, config_path: &Path, custom_config: Option<&Path>) -> Result<()> {
    config.render.backend = RenderBackend::Wgpu;
    config.save_atomic(config_path).context("enregistrement de wgpu dans la configuration")?;
    let mut argv = vec![std::env::current_exe().context("chemin de l'exécutable")?.to_string_lossy().into_owned()];
    if let Some(path) = custom_config {
        argv.push("--config".into());
        argv.push(path.display().to_string());
    }
    launch::spawn_detached(&argv).context("relance du Dock avec wgpu")?;
    Ok(())
}

// ─────────────────────────── marqueur de démarrage ───────────────────────────

fn marker_path(config_path: &Path) -> PathBuf {
    config_path.with_file_name("startup.lock")
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Moteur dont le démarrage n'a pas abouti, d'après le contenu d'un marqueur (`glow 1733390000`).
fn crashed_backend(marker: &str, now: u64) -> Option<RenderBackend> {
    let (name, started) = marker.trim().split_once(' ')?;
    let started: u64 = started.trim().parse().ok()?;
    (now.saturating_sub(started) >= STALE_AFTER.as_secs()).then(|| RenderBackend::from_name(name)).flatten()
}

/// Moteur du démarrage précédent, s'il n'est pas allé au bout.
pub fn previous_crash(config_path: &Path) -> Option<RenderBackend> {
    crashed_backend(&fs::read_to_string(marker_path(config_path)).ok()?, now_secs())
}

/// Marqueur « démarrage en cours » : posé au lancement, effacé après `HEALTHY_AFTER` de vie ou à la sortie normale
/// (y compris sur erreur ou panique rattrapée). Un plantage ou un arrêt brutal le laisse sur le disque.
pub struct StartupGuard {
    path: PathBuf,
}

impl StartupGuard {
    pub fn begin(config_path: &Path, backend: RenderBackend) -> Self {
        let path = marker_path(config_path);
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let _ = fs::write(&path, format!("{} {}", backend.name(), now_secs()));
        let timer_path = path.clone();
        thread::spawn(move || {
            thread::sleep(HEALTHY_AFTER);
            let _ = fs::remove_file(timer_path);
        });
        Self { path }
    }
}

impl Drop for StartupGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renderer_names_are_parsed() {
        assert_eq!(parse("glow").unwrap(), RenderBackend::Glow);
        assert_eq!(parse(" WGPU ").unwrap(), RenderBackend::Wgpu);
        assert!(parse("vulkan").is_err());
    }

    #[test]
    fn only_a_startup_failure_of_glow_triggers_the_fallback() {
        let quick = Duration::from_secs(2);
        assert!(should_fall_back(None, RenderBackend::Glow, quick));
        assert!(!should_fall_back(None, RenderBackend::Wgpu, quick), "wgpu n'a pas de repli");
        assert!(!should_fall_back(Some(RenderBackend::Glow), RenderBackend::Glow, quick), "choix explicite de l'utilisateur");
        assert!(!should_fall_back(None, RenderBackend::Glow, Duration::from_secs(60)), "erreur tardive : pas un problème de démarrage");
    }

    #[test]
    fn only_a_window_or_renderer_error_blames_the_renderer() {
        use dockcraft_ui::UiError;
        // Régression : une seconde instance (socket IPC déjà pris) faisait réécrire `backend = "wgpu"` dans la configuration.
        assert!(!UiError::App("une instance de DockCraft est déjà en cours d'exécution".into()).is_renderer_failure());
        assert!(UiError::Gui("NoGlutinConfigs".into()).is_renderer_failure());
    }

    #[test]
    fn an_old_marker_means_the_previous_start_died() {
        assert_eq!(crashed_backend("glow 1000", 1100), Some(RenderBackend::Glow));
        assert_eq!(crashed_backend("wgpu 1000", 1100), Some(RenderBackend::Wgpu));
        assert_eq!(crashed_backend("glow 1000", 1004), None, "récent : un autre Dock démarre peut-être");
        assert_eq!(crashed_backend("n'importe quoi", 1100), None);
        assert_eq!(crashed_backend("vulkan 1000", 1100), None);
    }

    #[test]
    fn the_marker_is_removed_on_normal_exit() {
        let dir = std::env::temp_dir().join(format!("dockcraft-startup-{}", std::process::id()));
        let config = dir.join("config.toml");
        {
            let _guard = StartupGuard::begin(&config, RenderBackend::Glow);
            assert!(marker_path(&config).exists());
        }
        assert!(!marker_path(&config).exists(), "sortie normale : pas de faux plantage au lancement suivant");
        let _ = fs::remove_dir_all(&dir);
    }
}
