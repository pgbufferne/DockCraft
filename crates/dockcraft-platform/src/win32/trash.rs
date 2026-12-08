//! Corbeille Windows : `SHQueryRecycleBinW` / `SHEmptyRecycleBinW` (mêmes signatures que le module `trash` Linux).

use std::mem::size_of;

use windows::{
    Win32::{
        Foundation::E_UNEXPECTED,
        UI::Shell::{SHEmptyRecycleBinW, SHQUERYRBINFO, SHQueryRecycleBinW},
    },
    core::PCWSTR,
};

const SHERB_NOCONFIRMATION: u32 = 0x0000_0001;
const SHERB_NOPROGRESSUI: u32 = 0x0000_0002;
const SHERB_NOSOUND: u32 = 0x0000_0004;

/// Nombre d'éléments, tous lecteurs confondus.
fn item_count() -> windows::core::Result<i64> {
    let mut info = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    // SAFETY : `info` est valide pour l'écriture et `cbSize` est renseigné ; racine nulle = tous les lecteurs.
    unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info)? };
    // Structure `packed(1)` : lecture par copie, jamais par référence.
    let n = info.i64NumItems;
    Ok(n)
}

/// `true` si la corbeille est vide (ou si son état est illisible : on ne bloque alors rien).
pub fn is_empty() -> bool {
    match item_count() {
        Ok(n) => n == 0,
        Err(e) => {
            tracing::debug!("SHQueryRecycleBinW: {e}");
            true
        }
    }
}

/// Vide la corbeille sans confirmation ni progression ni son : le menu de l'UI a déjà demandé confirmation.
/// Bloquant (peut durer plusieurs secondes sur une grosse corbeille).
pub fn empty() -> Result<(), String> {
    if matches!(item_count(), Ok(0)) {
        return Ok(()); // évite l'erreur de certaines versions de Windows sur une corbeille déjà vide
    }
    // SAFETY : aucun pointeur sauf la racine nulle (tous les lecteurs) ; pas de fenêtre parente.
    match unsafe { SHEmptyRecycleBinW(None, PCWSTR::null(), SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND) } {
        Ok(()) => Ok(()),
        // Certaines versions renvoient E_UNEXPECTED quand il n'y a plus rien à vider.
        Err(e) if e.code() == E_UNEXPECTED => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}
