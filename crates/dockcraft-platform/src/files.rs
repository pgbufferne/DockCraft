//! Particularités des fichiers selon le système : attributs de masquage et icônes natives.

use std::{fs::Metadata, path::Path};

use dockcraft_core::IconRef;

/// Le fichier porte-t-il l'attribut « caché » ou « système » ? Ces attributs n'existent que sous Windows : toujours `false` ailleurs.
///
/// Les noms commençant par un point ne sont pas concernés : c'est à l'appelant de les filtrer.
/// `meta` doit venir de `fs::symlink_metadata`, pour juger le lien lui-même et non sa cible.
pub fn has_hidden_attribute(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
        meta.file_attributes() & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

/// Icône propre au fichier : sous Windows le Shell la tire du chemin ; ailleurs, `fallback` (icône du thème selon le type).
pub fn native_icon(path: &Path, fallback: &IconRef) -> IconRef {
    #[cfg(windows)]
    {
        let _ = fallback;
        IconRef::Named(path.to_string_lossy().into_owned())
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        fallback.clone()
    }
}
