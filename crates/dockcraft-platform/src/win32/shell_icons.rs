//! Résolution d'icônes d'applications sous Windows. Exposé comme `dockcraft_platform::icons`, avec les
//! mêmes noms que `icons.rs` côté Unix (`detect_icon_theme`, `resolve_icon`) : le chargeur d'icônes de
//! l'UI n'a pas à changer.
//!
//! Un « nom d'icône » est un emplacement Windows `fichier,indice` (ex. `C:\...\firefox.exe,0`,
//! `%SystemRoot%\System32\shell32.dll,-4`) ou un simple chemin de fichier / de raccourci.

use windows::{
    Win32::{
        Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES,
        UI::{
            Shell::{SHDefExtractIconW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW},
            WindowsAndMessaging::{DestroyIcon, HICON},
        },
    },
    core::PCWSTR,
};

use super::{icons::hicon_to_image, shortcut::{expand_env, wide}};
use crate::backend::IconImage;

/// Pas de thèmes d'icônes sous Windows ; la valeur n'est qu'un témoin.
pub fn detect_icon_theme() -> String {
    "windows".to_owned()
}

/// Noms Freedesktop utilisés par le Dock → icônes système (indices de `shell32.dll`, Windows 10/11).
fn system_alias(name: &str) -> Option<&'static str> {
    Some(match name {
        "application-x-executable" => r"%SystemRoot%\System32\shell32.dll,2",
        "folder" | "inode-directory" | "folder-download" => r"%SystemRoot%\System32\shell32.dll,3",
        "user-trash" => r"%SystemRoot%\System32\shell32.dll,31",
        "user-trash-full" => r"%SystemRoot%\System32\shell32.dll,32",
        _ => return None,
    })
}

/// `fichier,indice` → (fichier, indice) ; sans indice valide, l'indice est 0.
fn split_location(name: &str) -> (String, i32) {
    match name.rsplit_once(',') {
        Some((file, idx)) => match idx.trim().parse::<i32>() {
            Ok(i) => (file.trim().to_owned(), i),
            Err(_) => (name.to_owned(), 0),
        },
        None => (name.to_owned(), 0),
    }
}

pub fn resolve_icon(name: &str, size_px: u32, _theme: &str) -> Option<IconImage> {
    let name = system_alias(name).unwrap_or(name);
    let (file, index) = split_location(&expand_env(name));
    let wfile = wide(file.as_ref());
    // SAFETY : `wfile` est terminé par un NUL et vit pendant les appels ; toute icône obtenue est détruite.
    unsafe {
        let mut large = HICON::default();
        if SHDefExtractIconW(PCWSTR(wfile.as_ptr()), index, 0, Some(&mut large as *mut HICON), None, size_px).is_ok() && !large.is_invalid() {
            let image = hicon_to_image(large);
            let _ = DestroyIcon(large);
            if image.is_some() {
                return image;
            }
        }
        // Repli : l'icône que l'Explorateur associe au fichier (raccourci, document…).
        let mut info = SHFILEINFOW::default();
        let got = SHGetFileInfoW(PCWSTR(wfile.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(0), Some(&mut info as *mut SHFILEINFOW), std::mem::size_of::<SHFILEINFOW>() as u32, SHGFI_ICON | SHGFI_LARGEICON);
        if got != 0 && !info.hIcon.is_invalid() {
            let image = hicon_to_image(info.hIcon);
            let _ = DestroyIcon(info.hIcon);
            return image;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locations_are_split() {
        assert_eq!(split_location(r"C:\a\b.exe,3"), (r"C:\a\b.exe".to_owned(), 3));
        assert_eq!(split_location(r"C:\a\b.dll,-12"), (r"C:\a\b.dll".to_owned(), -12));
        assert_eq!(split_location(r"C:\Mes, docs\b.lnk"), (r"C:\Mes, docs\b.lnk".to_owned(), 0));
    }
}