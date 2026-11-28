//! Lancement d'applications : détaché du Dock (son propre groupe de processus, entrées/sorties coupées).

use std::{io, os::unix::process::CommandExt, path::{Path, PathBuf}, process::{Command, Stdio}};

use crate::desktop_entry::{DesktopEntry, expand_exec};

/// Lance l'application, ou l'une de ses *Desktop Actions* (`action = Some("new-window")`).
/// Les fichiers déposés sur l'icône remplacent les codes `%f %F %u %U`.
pub fn launch_entry(entry: &DesktopEntry, action: Option<&str>, files: &[PathBuf]) -> io::Result<()> {
    let exec = match action {
        Some(id) => entry
            .actions
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.exec.as_str())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("action « {id} » inconnue pour {}", entry.id)))?,
        None => entry.exec.as_str(),
    };
    let mut argv = expand_exec(exec, entry, files);
    if argv.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "ligne Exec vide"));
    }
    if entry.terminal && action.is_none() {
        argv.splice(0..0, ["x-terminal-emulator".to_owned(), "-e".to_owned()]);
    }
    spawn_detached(&argv)
}

/// Ouvre un dossier ou un fichier avec l'application par défaut.
pub fn open_path(path: &Path) -> io::Result<()> {
    spawn_detached(&["xdg-open".to_owned(), path.to_string_lossy().into_owned()])
}

/// Ouvre la corbeille dans le gestionnaire de fichiers (même fonction sous Windows : `win32::launch::open_trash`).
pub fn open_trash() -> io::Result<()> {
    spawn_detached(&["xdg-open".to_owned(), "trash:///".to_owned()])
}

pub fn spawn_detached(argv: &[String]) -> io::Result<()> {
    let (prog, args) = argv.split_first().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "commande vide"))?;
    let mut child = Command::new(prog)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .env_remove("DESKTOP_STARTUP_ID")
        .spawn()?;
    // Évite les zombies sans bloquer l'UI.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
