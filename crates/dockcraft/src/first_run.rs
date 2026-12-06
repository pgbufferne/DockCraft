//! Premier lancement : applications épinglées d'après ce que le système désigne par défaut.
//!
//! Une liste figée (`firefox.desktop`, `nemo.desktop`…) ne convient qu'aux machines qui l'ont : sous Debian le
//! navigateur est `firefox-esr.desktop`. On interroge donc le système (Linux : `xdg-mime` ; Windows : le navigateur
//! par défaut du registre) et on ne garde que ce que le catalogue connaît, **sous l'identifiant du catalogue** — le
//! même texte que `WindowInfo::app_id`, sans quoi l'icône épinglée ne s'allumerait pas quand l'application tourne.

use std::{
    fs, io,
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

use dockcraft_platform::AppIndex;

/// Vrai si `config.toml` n'existe pas encore (ou est vide) : c'est le moment de choisir les applications épinglées.
pub fn is_first_run(path: &Path) -> bool {
    match fs::read_to_string(path) {
        Ok(text) => text.trim().is_empty(),
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    }
}

/// Identifiant du catalogue pour `name` (nom, identifiant partiel ou complet) ; `None` si l'application n'est pas installée.
/// Si `name` désigne un raccourci généré (`userapp-*.desktop`) ou caché (`no_display` / sans icône),
/// bascule sur l'entrée publique correspondante ayant le même exécutable.
fn canonical(index: &AppIndex, name: &str) -> Option<String> {
    let entry = index.get(name)?;
    #[cfg(not(windows))]
    if entry.no_display || entry.icon.is_none() || entry.id.starts_with("userapp-") {
        let bin = entry.exec.split_whitespace().next().unwrap_or("");
        let bin_name = Path::new(bin).file_name();
        if let Some(public) = index.entries().into_iter().find(|e| {
            !e.no_display
                && e.icon.is_some()
                && !e.id.starts_with("userapp-")
                && e.exec
                    .split_whitespace()
                    .next()
                    .and_then(|b| Path::new(b).file_name())
                    == bin_name
        }) {
            return Some(public.id.clone());
        }
    }
    Some(entry.id.clone())
}

/// Premier de `names` que le catalogue connaît.
fn first_installed(index: &AppIndex, names: &[&str]) -> Option<String> {
    names.iter().find_map(|n| canonical(index, n))
}

/// Ajoute `id` s'il existe et n'est pas déjà dans la liste.
fn push_unique(list: &mut Vec<String>, id: Option<String>) {
    if let Some(id) = id.filter(|id| !list.contains(id)) {
        list.push(id);
    }
}

/// Exécute une commande et renvoie sa sortie (sans espaces autour) si elle réussit. Plafonné à 2 s : un
/// utilitaire qui se bloque ne doit pas empêcher le Dock de démarrer.
fn run(program: &str, args: &[&str]) -> Option<String> {
    let (program, args): (String, Vec<String>) = (program.into(), args.iter().map(|a| (*a).into()).collect());
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut cmd = Command::new(program);
        cmd.args(args).stdin(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW : pas de console qui clignote
        }
        let _ = tx.send(cmd.output().ok());
    });
    let out = rx.recv_timeout(Duration::from_secs(2)).ok()??;
    let text = out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())?;
    (!text.is_empty()).then_some(text)
}

// ───────────────────────────────── Linux ─────────────────────────────────

/// Replis si le système ne désigne rien (installation minimale, `xdg-utils` absent) : le premier installé l'emporte.
#[cfg(not(windows))]
const FILE_MANAGERS: &[&str] = &["org.gnome.Nautilus", "nemo", "org.kde.dolphin", "thunar", "pcmanfm", "pcmanfm-qt", "caja", "nautilus"];
#[cfg(not(windows))]
const BROWSERS: &[&str] = &["firefox-esr", "firefox", "org.mozilla.firefox", "chromium", "google-chrome", "brave-browser", "vivaldi-stable", "org.gnome.Epiphany"];
/// Il n'existe pas de type MIME pour « le terminal » : on prend le premier installé.
#[cfg(not(windows))]
const TERMINALS: &[&str] = &[
    "org.gnome.Terminal", "org.gnome.Console", "xfce4-terminal", "org.kde.konsole", "konsole", "mate-terminal", "tilix", "alacritty", "kitty", "foot",
    "terminator", "lxterminal", "qterminal", "xterm",
];

/// Application par défaut d'un type MIME (`xdg-mime query default inode/directory` → `nemo.desktop`).
#[cfg(not(windows))]
fn xdg_default(mime: &str) -> Option<String> {
    let first_line = run("xdg-mime", &["query", "default", mime])?.lines().next()?.trim().to_owned();
    first_line.ends_with(".desktop").then_some(first_line)
}

/// Gestionnaire de fichiers, navigateur, messagerie (s'il y en a un par défaut) et terminal.
#[cfg(not(windows))]
pub fn default_pinned(index: &AppIndex) -> Vec<String> {
    // Le premier type MIME dont l'application par défaut est installée.
    let by_mime = |mimes: &[&str]| mimes.iter().find_map(|m| xdg_default(m).and_then(|id| canonical(index, &id)));
    let mut pinned = Vec::new();
    push_unique(&mut pinned, by_mime(&["inode/directory"]).or_else(|| first_installed(index, FILE_MANAGERS)));
    push_unique(&mut pinned, by_mime(&["x-scheme-handler/https", "x-scheme-handler/http", "text/html"]).or_else(|| first_installed(index, BROWSERS)));
    push_unique(&mut pinned, by_mime(&["x-scheme-handler/mailto"]));
    push_unique(&mut pinned, first_installed(index, TERMINALS));
    pinned
}

// ──────────────────────────────── Windows ────────────────────────────────

#[cfg(windows)]
const BROWSERS: &[&str] = &["firefox", "chrome", "msedge", "brave", "vivaldi", "opera"];

/// Nom d'exécutable (sans `.exe`) du navigateur qu'indique un `ProgId` Windows (`FirefoxURL-308046B0AF4A39CB`).
#[cfg_attr(not(windows), allow(dead_code))]
fn browser_stem(prog_id: &str) -> Option<&'static str> {
    const KNOWN: [(&str, &str); 6] = [("FirefoxURL", "firefox"), ("ChromeHTML", "chrome"), ("MSEdge", "msedge"), ("BraveHTML", "brave"), ("VivaldiHTM", "vivaldi"), ("Opera", "opera")];
    KNOWN.iter().find(|(prefix, _)| prog_id.starts_with(prefix)).map(|(_, stem)| *stem)
}

/// Valeur de `ProgId` dans la sortie de `reg query … /v ProgId` (`    ProgId    REG_SZ    ChromeHTML`).
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_reg_prog_id(output: &str) -> Option<&str> {
    output.lines().find_map(|l| {
        let mut parts = l.split_whitespace();
        (parts.next() == Some("ProgId")).then(|| parts.nth(1)).flatten()
    })
}

#[cfg(windows)]
fn default_browser_stem() -> Option<&'static str> {
    let key = r"HKCU\Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoice";
    let output = run("reg", &["query", key, "/v", "ProgId"])?;
    browser_stem(parse_reg_prog_id(&output)?)
}

/// Explorateur, navigateur par défaut, terminal. Les noms de raccourcis de l'Explorateur ne sont pas traduits sur
/// le disque (seul l'affichage l'est) ; les applications sont retrouvées par nom d'exécutable, donc quelle que
/// soit la langue du système ou le dossier où l'éditeur a rangé son raccourci.
#[cfg(windows)]
pub fn default_pinned(index: &AppIndex) -> Vec<String> {
    let mut pinned = Vec::new();
    push_unique(&mut pinned, canonical(index, "File Explorer.lnk").or_else(|| canonical(index, "explorer")));
    push_unique(&mut pinned, default_browser_stem().and_then(|stem| canonical(index, stem)).or_else(|| first_installed(index, BROWSERS)));
    // Windows Terminal est une application du Store (cf. `ABSTRACTION_LAYER.md`, « Application ids »).
    push_unique(&mut pinned, canonical(index, r"shell:AppsFolder\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App").or_else(|| canonical(index, "powershell")));
    pinned
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_run_means_no_file_or_an_empty_one() {
        let dir = std::env::temp_dir().join(format!("dockcraft-first-run-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        assert!(is_first_run(&path), "fichier absent");
        fs::write(&path, "  \n").unwrap();
        assert!(is_first_run(&path), "fichier vide");
        fs::write(&path, "pinned = []\n").unwrap();
        assert!(!is_first_run(&path), "configuration existante, même sans application épinglée");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prog_ids_map_to_browser_executables() {
        assert_eq!(browser_stem("FirefoxURL-308046B0AF4A39CB"), Some("firefox"));
        assert_eq!(browser_stem("ChromeHTML"), Some("chrome"));
        assert_eq!(browser_stem("MSEdgeHTM"), Some("msedge"));
        assert_eq!(browser_stem("OperaStable"), Some("opera"));
        assert_eq!(browser_stem("AppXq0fevzme2pys62n3e0fbqa7peapykr8v"), None, "inconnu : on retombe sur la liste des navigateurs installés");
    }

    #[test]
    fn registry_output_is_parsed() {
        let out = "\r\nHKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\Shell\\Associations\\UrlAssociations\\https\\UserChoice\r\n    ProgId    REG_SZ    FirefoxURL-308046B0AF4A39CB\r\n\r\n";
        assert_eq!(parse_reg_prog_id(out), Some("FirefoxURL-308046B0AF4A39CB"));
        assert_eq!(parse_reg_prog_id("ERROR: The system was unable to find the specified registry key or value."), None);
    }
}
