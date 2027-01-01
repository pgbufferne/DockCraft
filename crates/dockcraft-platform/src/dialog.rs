//! Boîtes de dialogue du système, sans dépendance de fenêtrage : on délègue à un outil externe.

use std::path::PathBuf;

/// Sélecteur de dossier natif (PowerShell sous Windows, `zenity` puis `kdialog` ailleurs). `None` : annulé ou indisponible.
///
/// Bloquant : à appeler hors du thread UI.
pub fn pick_folder(title: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // Le titre vient d'un fichier de langue : on double les apostrophes (droites et typographiques, que PowerShell
        // traite aussi comme des délimiteurs) pour qu'il reste du texte et ne devienne jamais du code.
        let title: String = title.chars().flat_map(|c| std::iter::repeat_n(c, if matches!(c, '\'' | '‘' | '’' | '‚' | '‛') { 2 } else { 1 })).collect();
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; $f = New-Object System.Windows.Forms.FolderBrowserDialog; $f.Description = '{title}'; if ($f.ShowDialog() -eq 'OK') {{ [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; Write-Output $f.SelectedPath }}"
        );
        let out = std::process::Command::new("powershell").args(["-NoProfile", "-STA", "-Command", &script]).creation_flags(CREATE_NO_WINDOW).output().ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!s.is_empty()).then(|| PathBuf::from(s))
    }
    #[cfg(not(windows))]
    {
        let zenity_title = format!("--title={title}");
        for (bin, args) in [("zenity", vec!["--file-selection", "--directory", &zenity_title]), ("kdialog", vec!["--getexistingdirectory", ".", "--title", title])] {
            if let Ok(out) = std::process::Command::new(bin).args(&args).output()
                && out.status.success()
            {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                if !s.is_empty() {
                    return Some(PathBuf::from(s));
                }
            }
        }
        None
    }
}
