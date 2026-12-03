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
            let exe = std::env::current_exe()?;
            let content = format!(
                "[Desktop Entry]\nType=Application\nName=DockCraft\nComment=macOS-inspired dock\nExec=\"{}\"\nIcon=dockcraft\nTerminal=false\nCategories=Utility;\nX-GNOME-Autostart-enabled=true\n",
                exe.display()
            );
            std::fs::write(path, content)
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
        Err(std::io::Error::new(std::io::ErrorKind::Other, "échec de la mise à jour du Registre Windows"))
    }
}
