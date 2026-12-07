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
        let terminal = pick_terminal(std::env::var("TERMINAL").ok().as_deref(), command_in_path).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "aucun terminal trouvé pour lancer cette application (définir la variable TERMINAL)")
        })?;
        argv.splice(0..0, terminal);
    }
    spawn_detached(&argv)
}

/// Terminaux connus, dans l'ordre de préférence : (exécutable, arguments à placer avant la commande à lancer).
/// `x-terminal-emulator` (système d'alternatives de Debian, Ubuntu, Mint) respecte le choix de l'utilisateur ;
/// les autres couvrent Fedora, Arch, openSUSE, KDE, XFCE, MATE…
const TERMINALS: &[(&str, &[&str])] = &[
    ("x-terminal-emulator", &["-e"]),
    ("gnome-terminal", &["--"]),
    ("konsole", &["-e"]),
    ("xfce4-terminal", &["-x"]),
    ("mate-terminal", &["-x"]),
    ("lxterminal", &["-e"]),
    ("terminator", &["-x"]),
    ("alacritty", &["-e"]),
    ("kitty", &[]),
    ("foot", &[]),
    ("wezterm", &["start", "--"]),
    ("xterm", &["-e"]),
];

/// Préfixe de ligne de commande d'un terminal : `$TERMINAL` s'il est défini et installé (convention `-e`), sinon le
/// premier terminal connu présent. `None` si aucun n'est trouvé.
fn pick_terminal(env_terminal: Option<&str>, available: impl Fn(&str) -> bool) -> Option<Vec<String>> {
    if let Some(term) = env_terminal.map(str::trim).filter(|t| !t.is_empty() && available(t)) {
        // Un `$TERMINAL` qui est un terminal connu garde ses arguments propres (`gnome-terminal --`, `kitty`…).
        let args = TERMINALS.iter().find(|(name, _)| *name == term).map_or(&["-e"][..], |(_, args)| *args);
        return Some(std::iter::once(term).chain(args.iter().copied()).map(str::to_owned).collect());
    }
    TERMINALS.iter().find(|(name, _)| available(name)).map(|(name, args)| std::iter::once(*name).chain(args.iter().copied()).map(str::to_owned).collect())
}

/// Un exécutable de ce nom existe-t-il dans le `PATH` ?
fn command_in_path(name: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    if name.contains('/') {
        return Path::new(name).metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    }
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| dir.join(name).metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_choice_follows_the_environment_then_the_known_list() {
        let have = |names: &'static [&'static str]| move |n: &str| names.contains(&n);
        let words = |v: Option<Vec<String>>| v.unwrap().join(" ");
        // Debian/Ubuntu/Mint : le système d'alternatives passe en premier.
        assert_eq!(words(pick_terminal(None, have(&["x-terminal-emulator", "xterm"]))), "x-terminal-emulator -e");
        // Régression : Fedora, Arch… n'ont pas x-terminal-emulator.
        assert_eq!(words(pick_terminal(None, have(&["gnome-terminal", "xterm"]))), "gnome-terminal --");
        assert_eq!(words(pick_terminal(None, have(&["konsole"]))), "konsole -e");
        assert_eq!(words(pick_terminal(None, have(&["xfce4-terminal"]))), "xfce4-terminal -x");
        assert_eq!(words(pick_terminal(None, have(&["kitty"]))), "kitty");
        assert_eq!(words(pick_terminal(None, have(&["wezterm"]))), "wezterm start --");
        // $TERMINAL l'emporte s'il est installé ; inconnu : convention `-e` ; connu : ses propres arguments.
        assert_eq!(words(pick_terminal(Some("st"), have(&["st", "xterm"]))), "st -e");
        assert_eq!(words(pick_terminal(Some("gnome-terminal"), have(&["gnome-terminal"]))), "gnome-terminal --");
        assert_eq!(words(pick_terminal(Some("absent"), have(&["xterm"]))), "xterm -e", "$TERMINAL non installé : on l'ignore");
        assert!(pick_terminal(None, have(&[])).is_none());
    }
}
