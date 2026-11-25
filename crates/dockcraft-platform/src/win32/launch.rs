//! Lancement d'applications : `ShellExecuteExW` (même comportement que le menu Démarrer).
//! Mêmes noms de fonctions que `launch.rs` côté Unix.

use std::{
    io,
    mem::size_of,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use windows::{
    Win32::UI::{
        Shell::{SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW, ShellExecuteExW},
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
    core::{PCWSTR, w},
};

use super::{catalog::AppEntry, shortcut::wide};

const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

fn quote(p: &Path) -> String {
    format!("\"{}\"", p.display().to_string().replace('"', ""))
}

fn shell_execute(file: &Path, parameters: Option<&str>, dir: Option<&Path>) -> io::Result<()> {
    let wfile = wide(file.as_os_str());
    let wparams = parameters.map(|p| wide(p.as_ref()));
    let wdir = dir.map(|d| wide(d.as_os_str()));
    let ptr = |v: &Option<Vec<u16>>| v.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr()));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("open"),
        lpFile: PCWSTR(wfile.as_ptr()),
        lpParameters: ptr(&wparams),
        lpDirectory: ptr(&wdir),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY : tous les tampons (`wfile`, `wparams`, `wdir`) vivent jusqu'à la fin de l'appel.
    unsafe { ShellExecuteExW(&mut info) }.map_err(io::Error::from)
}

/// Lance l'application. Sans fichier : le raccourci lui-même (arguments, dossier, mode d'ouverture
/// et « exécuter en tant que » sont respectés). Avec des fichiers déposés sur l'icône : la cible du
/// raccourci, avec ses arguments puis les fichiers.
pub fn launch_entry(entry: &AppEntry, action: Option<&str>, files: &[PathBuf]) -> io::Result<()> {
    if let Some(id) = action {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("action « {id} » inconnue pour {}", entry.id)));
    }
    if files.is_empty() {
        return shell_execute(&entry.link, None, entry.working_dir.as_deref());
    }
    let target = entry.target.as_deref().ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "ce raccourci n'a pas de cible : dépôt de fichiers impossible"))?;
    let mut params = entry.arguments.clone();
    for f in files {
        if !params.is_empty() {
            params.push(' ');
        }
        params.push_str(&quote(f));
    }
    shell_execute(target, Some(&params), entry.working_dir.as_deref())
}

/// Ouvre un dossier, un fichier ou une URL avec l'application par défaut.
pub fn open_path(path: &Path) -> io::Result<()> {
    shell_execute(path, None, None)
}

/// Ouvre la corbeille dans l'Explorateur.
pub fn open_trash() -> io::Result<()> {
    shell_execute(Path::new("shell:RecycleBinFolder"), None, None)
}

/// Découpe une ligne de commande (`"C:\\Program Files\\App\\app.exe" --option`) en arguments :
/// les guillemets doubles regroupent, les espaces séparent. Pas d'autre échappement.
pub fn split_command(line: &str) -> Vec<String> {
    let (mut out, mut cur, mut quoted, mut started) = (Vec::new(), String::new(), false, false);
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            c => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started {
        out.push(cur);
    }
    out
}

/// Lance un programme détaché du Dock (sa propre console absente, son propre groupe de processus).
pub fn spawn_detached(argv: &[String]) -> io::Result<()> {
    let (prog, args) = argv.split_first().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "commande vide"))?;
    let mut child = Command::new(prog)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()?;
    // Évite d'accumuler des handles de processus sans bloquer l'UI.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::split_command;

    #[test]
    fn command_lines_are_split() {
        assert_eq!(split_command(r#""C:\Program Files\App\a.exe" --x "b c""#), [r"C:\Program Files\App\a.exe", "--x", "b c"]);
        assert_eq!(split_command("  wt   -d  . "), ["wt", "-d", "."]);
        assert!(split_command("   ").is_empty());
    }
}
