//! Sortie console de la CLI sous Windows.
//!
//! L'exécutable de release est du sous-système « windows » (le Dock ne doit pas ouvrir de fenêtre de console) : lancé depuis
//! cmd.exe ou PowerShell, il n'a donc ni sortie standard ni sortie d'erreur, et `dockcraft --state` n'afficherait rien.
//! On se rattache à la console du terminal parent, quand il y en a une, avant que clap ou la CLI n'écrivent quoi que ce soit.

use windows::{
    Win32::{
        Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE, FILE_SHARE_WRITE, OPEN_EXISTING},
        System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle},
    },
    core::w,
};

/// À appeler en tout début de `main`. Sans effet quand il n'y a pas de console parent (lancement par l'Explorateur,
/// raccourci, démarrage automatique) ou quand la sortie est déjà redirigée vers un fichier ou un tube.
pub fn attach_parent_console() {
    // SAFETY: appels Win32 sans pointeur partagé avec le système ; un échec signifie seulement « pas de console ».
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            return;
        }
        for which in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            if has_std_handle(which) {
                continue; // redirigée (`> fichier`, `| more`) : on la respecte
            }
            if let Ok(console) = CreateFileW(w!("CONOUT$"), FILE_GENERIC_WRITE.0, FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, None) {
                let _ = SetStdHandle(which, console);
            }
        }
    }
}

/// Le processus a-t-il déjà une sortie standard valide (héritée d'un fichier, d'un tube ou d'une console) ?
///
/// # Safety
/// Appel Win32 sans condition particulière ; `unsafe` seulement parce que `GetStdHandle` l'est dans le crate `windows`.
unsafe fn has_std_handle(which: STD_HANDLE) -> bool {
    // SAFETY: lecture d'un handle standard du processus courant.
    matches!(unsafe { GetStdHandle(which) }, Ok(h) if !h.is_invalid() && !h.0.is_null())
}
