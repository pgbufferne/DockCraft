//! Résolution d'icônes d'applications sous Windows. Exposé comme `dockcraft_platform::icons`, avec les
//! mêmes noms que `icons.rs` côté Unix (`detect_icon_theme`, `resolve_icon`) : le chargeur d'icônes de
//! l'UI n'a pas à changer.
//!
//! Un « nom d'icône » est un emplacement Windows `fichier,indice` (ex. `C:\...\firefox.exe,0`,
//! `%SystemRoot%\System32\shell32.dll,-4`) ou un simple chemin de fichier / de raccourci.

use windows::{
    Win32::{
        Storage::FileSystem::{FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES},
        UI::{
            Shell::{SHDefExtractIconW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW},
            WindowsAndMessaging::{DestroyIcon, HICON},
        },
    },
    core::PCWSTR,
};


use super::{icons::{aumid_icon, hicon_to_image}, shortcut::{expand_env, wide}};
use crate::backend::IconImage;

/// Noms Freedesktop de l'icône « toutes les applications » (grille 3×3) : Windows n'a pas d'équivalent.
fn is_app_grid(name: &str) -> bool {
    let n = name.to_lowercase();
    ["view-app-grid", "view-grid", "show-apps", "applications-all", "app-launcher"].iter().any(|k| n.contains(k))
}

/// Grille de 3×3 carrés arrondis blancs sur fond transparent, dessinée ici (alpha prémultiplié, bords lissés).
fn app_grid_icon(size_px: u32) -> IconImage {
    let n = size_px.clamp(16, 512);
    let nf = n as f32;
    let margin = nf * 0.20;
    let gap = nf * 0.08;
    let cell = (nf - 2.0 * margin - 2.0 * gap) / 3.0;
    let radius = cell * 0.28;
    let mut px = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let mut coverage = 0.0f32;
            for row in 0..3 {
                for col in 0..3 {
                    let cx = margin + col as f32 * (cell + gap) + cell / 2.0;
                    let cy = margin + row as f32 * (cell + gap) + cell / 2.0;
                    // Distance signée à un carré arrondi centré en (cx, cy).
                    let dx = (fx - cx).abs() - (cell / 2.0 - radius);
                    let dy = (fy - cy).abs() - (cell / 2.0 - radius);
                    let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt() + dx.max(dy).min(0.0) - radius;
                    coverage = coverage.max((0.5 - outside).clamp(0.0, 1.0));
                }
            }
            let alpha = (coverage * 255.0).round() as u8;
            let c = (coverage * 240.0).round() as u8; // blanc légèrement adouci, prémultiplié
            px.extend_from_slice(&[c, c, c, alpha]);
        }
    }
    IconImage { width: n, height: n, rgba_premultiplied: px }
}

/// Préfixe des « noms d'icône » désignant une application UWP / Store par son AUMID.
pub(super) const UWP_ICON_PREFIX: &str = r"shell:AppsFolder\";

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
    if is_app_grid(name) {
        return Some(app_grid_icon(size_px));
    }
    // Application UWP / Store : `shell:AppsFolder\<AUMID>` (cf. `catalog::uwp_entry`), pas un fichier.
    if let Some(aumid) = name.strip_prefix(UWP_ICON_PREFIX) {
        return aumid_icon(aumid, size_px);
    }
    let name = system_alias(name).unwrap_or(name);
    let (file, index) = split_location(&expand_env(name));
    let wfile = wide(file.as_ref());
    // SAFETY : `wfile` est terminé par un NUL et vit pendant les appels ; toute icône obtenue est détruite.
    let ext = std::path::Path::new(&file)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_binary_or_link = matches!(ext.as_str(), "exe" | "dll" | "ico" | "icl" | "cpl" | "scr" | "lnk");

    // SAFETY : `wfile` est terminé par un NUL et vit pendant les appels ; toute icône obtenue est détruite.
    unsafe {
        if is_binary_or_link {
            let mut large = HICON::default();
            if SHDefExtractIconW(PCWSTR(wfile.as_ptr()), index, 0, Some(&mut large as *mut HICON), None, size_px).is_ok() && !large.is_invalid() {
                let image = hicon_to_image(large);
                let _ = DestroyIcon(large);
                if image.is_some() {
                    return image;
                }
            }
        }
        // Pour les documents (.jpg, .pdf, etc.), `SHGFI_USEFILEATTRIBUTES` lit l'icône associée à
        // l'extension depuis le registre sans jamais ouvrir le fichier (évite les alertes anti-ransomware).
        let (attrs, flags) = if !is_binary_or_link && !ext.is_empty() {
            (FILE_ATTRIBUTE_NORMAL, SHGFI_ICON | SHGFI_LARGEICON | SHGFI_USEFILEATTRIBUTES)
        } else {
            (FILE_FLAGS_AND_ATTRIBUTES(0), SHGFI_ICON | SHGFI_LARGEICON)
        };
        let mut info = SHFILEINFOW::default();
        let got = SHGetFileInfoW(PCWSTR(wfile.as_ptr()), attrs, Some(&mut info as *mut SHFILEINFOW), std::mem::size_of::<SHFILEINFOW>() as u32, flags);
        if got != 0 && !info.hIcon.is_invalid() {
            let image = hicon_to_image(info.hIcon);
            let _ = DestroyIcon(info.hIcon);
            return image;
        }
    }

    tracing::debug!("icône introuvable : « {name} »");
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_grid_icon_is_a_3x3_grid() {
        assert!(is_app_grid("view-app-grid-symbolic") && is_app_grid("applications-all") && !is_app_grid("folder"));
        let i = app_grid_icon(64);
        assert_eq!((i.width, i.height, i.rgba_premultiplied.len()), (64, 64, 64 * 64 * 4));
        let alpha = |x: usize, y: usize| i.rgba_premultiplied[(y * 64 + x) * 4 + 3];
        assert_eq!(alpha(0, 0), 0, "coin transparent");
        assert_eq!(alpha(32, 32), 255, "centre du carré du milieu");
        assert_eq!(alpha(32, 24), 0, "l'espace entre deux rangées reste transparent");
    }

    #[test]
    fn uwp_icon_names_are_recognised() {
        let name = r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App";
        assert_eq!(name.strip_prefix(UWP_ICON_PREFIX), Some("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"));
        assert_eq!(r"C:\a\b.exe,0".strip_prefix(UWP_ICON_PREFIX), None);
    }

    #[test]
    fn locations_are_split() {
        assert_eq!(split_location(r"C:\a\b.exe,3"), (r"C:\a\b.exe".to_owned(), 3));
        assert_eq!(split_location(r"C:\a\b.dll,-12"), (r"C:\a\b.dll".to_owned(), -12));
        assert_eq!(split_location(r"C:\Mes, docs\b.lnk"), (r"C:\Mes, docs\b.lnk".to_owned(), 0));
    }
}