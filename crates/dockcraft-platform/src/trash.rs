//! Corbeille Freedesktop (`$XDG_DATA_HOME/Trash`, par défaut `~/.local/share/Trash`).

use std::{fs, io, path::{Path, PathBuf}, process::{Command, Stdio}};

/// Répertoire de la corbeille de l'utilisateur.
pub fn trash_dir() -> PathBuf {
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".local/share"));
    data_home.join("Trash")
}

pub fn is_empty() -> bool {
    is_empty_in(&trash_dir())
}

/// `true` si `files/` est absent ou vide.
pub fn is_empty_in(trash: &Path) -> bool {
    fs::read_dir(trash.join("files")).map(|mut d| d.next().is_none()).unwrap_or(true)
}

/// Vide la corbeille. `gio trash --empty` d'abord (il gère aussi les corbeilles des autres volumes), puis
/// **on vérifie** : sans GVfs, `gio` peut sortir avec succès sans rien faire — dans ce cas (ou si `gio` est
/// absent) on supprime directement le contenu de `files/` et `info/`.
pub fn empty() -> io::Result<()> {
    let _ = Command::new("gio").args(["trash", "--empty"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    if is_empty() { Ok(()) } else { empty_in(&trash_dir()) }
}

/// Suppression « sûre » : seul le *contenu* de `files/` et `info/` est effacé (jamais les dossiers eux-mêmes),
/// les liens symboliques sont supprimés en tant que liens — jamais suivis. Meilleur effort : on continue après
/// une erreur et on renvoie la première.
pub fn empty_in(trash: &Path) -> io::Result<()> {
    let mut first_error = None;
    for sub in ["files", "info"] {
        if let Err(e) = remove_children(&trash.join(sub)) {
            first_error.get_or_insert(e);
        }
    }
    let _ = fs::remove_file(trash.join("directorysizes")); // cache de tailles, recalculé par les gestionnaires
    first_error.map_or(Ok(()), Err)
}

fn remove_children(dir: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut first_error = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let result = match fs::symlink_metadata(&path) {
            Ok(m) if m.is_dir() => fs::remove_dir_all(&path),
            Ok(_) => fs::remove_file(&path),
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            first_error.get_or_insert(e);
        }
    }
    first_error.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn empties_files_and_info_but_never_follows_symlinks() {
        let base = std::env::temp_dir().join(format!("dockcraft-trash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (trash, outside) = (base.join("Trash"), base.join("outside"));
        fs::create_dir_all(trash.join("files/dossier/sous")).unwrap();
        fs::create_dir_all(trash.join("info")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("precieux.txt"), "à garder").unwrap();
        fs::write(trash.join("files/a.txt"), "x").unwrap();
        fs::write(trash.join("files/dossier/sous/b.txt"), "y").unwrap();
        fs::write(trash.join("info/a.txt.trashinfo"), "[Trash Info]").unwrap();
        fs::write(trash.join("directorysizes"), "1 2 dossier").unwrap();
        symlink(&outside, trash.join("files/lien")).unwrap(); // lien vers un dossier extérieur

        assert!(!is_empty_in(&trash));
        empty_in(&trash).unwrap();

        assert!(is_empty_in(&trash));
        assert!(trash.join("files").is_dir() && trash.join("info").is_dir(), "les dossiers eux-mêmes restent");
        assert!(!trash.join("directorysizes").exists());
        assert_eq!(fs::read_to_string(outside.join("precieux.txt")).unwrap(), "à garder", "le lien n'a pas été suivi");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn missing_trash_counts_as_empty_and_emptying_it_is_a_no_op() {
        let nowhere = std::env::temp_dir().join("dockcraft-trash-absente");
        assert!(is_empty_in(&nowhere));
        assert!(empty_in(&nowhere).is_ok());
    }
}
