//! Gestion du démarrage automatique de DockCraft à l'ouverture de session (Linux XDG + Registre Windows).

/// Indique si DockCraft est configuré pour démarrer automatiquement avec la session.
pub fn is_enabled() -> bool {
    #[cfg(target_os = "linux")]
    {
        desktop_file_path().is_some_and(|p| p.exists())
    }
    #[cfg(windows)]
    {
        win32_is_enabled()
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        false
    }
}

/// Active ou désactive le démarrage automatique de DockCraft.
pub fn set_enabled(enable: bool) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let Some(path) = desktop_file_path() else {
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "répertoire HOME introuvable"));
        };
        if enable {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let exe = installed_exe_path(std::env::current_exe()?);
            std::fs::write(path, autostart_entry(&exe))
        } else if path.exists() {
            std::fs::remove_file(path)
        } else {
            Ok(())
        }
    }
    #[cfg(windows)]
    {
        win32_set_enabled(enable)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = enable;
        Ok(())
    }
}

/// Contenu de `~/.config/autostart/dockcraft.desktop` pour cet exécutable.
#[cfg(any(target_os = "linux", test))]
fn autostart_entry(exe: &std::path::Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=DockCraft\nComment=macOS-inspired dock\nExec={}\nIcon=dockcraft\nTerminal=false\nCategories=Utility;\nX-GNOME-Autostart-enabled=true\n",
        desktop_exec_quote(&exe.to_string_lossy())
    )
}

/// Quote un argument pour la clé `Exec` d'un fichier `.desktop` (spécification Desktop Entry) : guillemets doubles ; `"`, `` ` ``,
/// `$` et `\` y sont précédés d'une barre oblique inverse (elle-même doublée par la règle générale des chaînes, d'où `\\\\` pour
/// une vraie barre) ; `%` est doublé pour ne pas être pris pour un code de champ (`%f`, `%u`…).
#[cfg(any(target_os = "linux", test))]
fn desktop_exec_quote(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    for c in arg.chars() {
        match c {
            '"' | '`' | '$' => {
                out.push_str("\\\\");
                out.push(c);
            }
            '\\' => out.push_str("\\\\\\\\"),
            '%' => out.push_str("%%"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Après une mise à jour du paquet pendant que le Dock tourne, Linux désigne l'ancien exécutable par « <chemin> (deleted) » :
/// on retrouve le chemin réel (le nouvel exécutable installé au même endroit) pour ne pas écrire un lancement cassé.
#[cfg(any(target_os = "linux", test))]
fn installed_exe_path(exe: std::path::PathBuf) -> std::path::PathBuf {
    exe.to_str()
        .and_then(|s| s.strip_suffix(" (deleted)"))
        .map(std::path::PathBuf::from)
        .filter(|real| real.exists())
        .unwrap_or(exe)
}

#[cfg(target_os = "linux")]
fn desktop_file_path() -> Option<std::path::PathBuf> {
    let config_dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))?;
    Some(config_dir.join("autostart").join("dockcraft.desktop"))
}

#[cfg(windows)]
fn win32_is_enabled() -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("reg")
        .args(["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "DockCraft"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .is_ok_and(|o| o.status.success())
}

#[cfg(windows)]
fn win32_set_enabled(enable: bool) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let status = if enable {
        let exe = std::env::current_exe()?;
        let val = format!("\"{}\"", exe.display());
        std::process::Command::new("reg")
            .args(["add", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "DockCraft", "/t", "REG_SZ", "/d", &val, "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .status()?
    } else {
        std::process::Command::new("reg")
            .args(["delete", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "DockCraft", "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .status()?
    };
    if status.success() || !enable {
        Ok(())
    } else {
        Err(std::io::Error::other("échec de la mise à jour du Registre Windows"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_paths_are_quoted_for_desktop_files() {
        assert_eq!(desktop_exec_quote("/usr/bin/dockcraft"), r#""/usr/bin/dockcraft""#);
        assert_eq!(desktop_exec_quote("/home/a b/dock craft"), r#""/home/a b/dock craft""#, "les espaces restent dans les guillemets");
        assert_eq!(desktop_exec_quote("/opt/100%/dock"), r#""/opt/100%%/dock""#, "% doublé : pas un code de champ");
        assert_eq!(desktop_exec_quote("/o$p/`x`"), r#""/o\\$p/\\`x\\`""#);
        assert_eq!(desktop_exec_quote(r#"/a"b"#), r#""/a\\"b""#);
        assert_eq!(desktop_exec_quote(r"/a\b"), r#""/a\\\\b""#, "vraie barre oblique : quatre barres dans le fichier");
    }

    #[test]
    fn the_autostart_entry_runs_the_given_executable() {
        let entry = autostart_entry(std::path::Path::new("/usr/bin/dockcraft"));
        assert!(entry.starts_with("[Desktop Entry]\nType=Application\n"));
        assert!(entry.contains("\nExec=\"/usr/bin/dockcraft\"\n"));
        assert!(entry.contains("\nTerminal=false\n"));
    }

    #[test]
    fn a_replaced_executable_keeps_its_real_path() {
        let dir = std::env::temp_dir().join(format!("dockcraft-autostart-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let real = dir.join("dockcraft");
        std::fs::write(&real, b"").unwrap();
        let deleted = std::path::PathBuf::from(format!("{} (deleted)", real.display()));
        assert_eq!(installed_exe_path(deleted), real);
        // Pas de nouvel exécutable à cet endroit : on garde ce que le système indique.
        let gone = std::path::PathBuf::from(format!("{} (deleted)", dir.join("absent").display()));
        assert_eq!(installed_exe_path(gone.clone()), gone);
        std::fs::remove_dir_all(&dir).ok();
    }
}
