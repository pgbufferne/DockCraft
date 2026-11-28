//! Garde-fou contre la réapparition du cadre Windows (barre de titre à 3 boutons) autour du Dock.
//!
//! `setup_dock_window` retire le cadre une fois, mais la boîte à outils de fenêtres (winit) réécrit parfois
//! les styles de la fenêtre (changement d'état, de focus, de taille…) et rend le cadre l'espace d'un instant.
//! La fenêtre est donc « sous-classée » : Windows envoie `WM_STYLECHANGING` *avant* tout changement de style,
//! et on y retire le cadre de la valeur demandée, si bien qu'il ne peut plus apparaître.
//!
//! Même sans style de cadre, Windows peut garder une zone non cliente (ligne grise de 1 px en haut de la fenêtre) et la
//! repeindre en style classique (« Windows 95 », barre de titre à 3 boutons) à chaque activation. On la supprime donc :
//! `WM_NCCALCSIZE` rend toute la fenêtre cliente, `WM_NCPAINT` est ignoré et `WM_NCACTIVATE` ne redessine rien.

use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::{
            GWL_EXSTYLE, GWL_STYLE, STYLESTRUCT, WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCPAINT, WM_STYLECHANGING, WS_EX_APPWINDOW, WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME, WS_EX_STATICEDGE,
            WS_EX_TOOLWINDOW, WS_EX_WINDOWEDGE, WS_POPUP,
        },
    },
};

use super::FRAME_STYLES;

const SUBCLASS_ID: usize = 0xD0C4_C0DE;

/// Styles étendus qu'on ne laisse jamais revenir (bords, et `APPWINDOW` qui ferait réapparaître le Dock dans la barre des tâches).
const EX_STRIPPED: u32 = WS_EX_APPWINDOW.0 | WS_EX_WINDOWEDGE.0 | WS_EX_CLIENTEDGE.0 | WS_EX_DLGMODALFRAME.0 | WS_EX_STATICEDGE.0;

unsafe extern "system" fn dock_subclass_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _id: usize, _data: usize) -> LRESULT {
    if msg == WM_STYLECHANGING && lparam.0 != 0 {
        // SAFETY : pour ce message, `lparam` pointe vers une `STYLESTRUCT` que le gestionnaire peut modifier.
        let ss = unsafe { &mut *(lparam.0 as *mut STYLESTRUCT) };
        let kind = wparam.0 as i32;
        let wanted = if kind == GWL_STYLE.0 {
            Some((ss.styleNew & !FRAME_STYLES) | WS_POPUP.0)
        } else if kind == GWL_EXSTYLE.0 {
            Some((ss.styleNew & !EX_STRIPPED) | WS_EX_TOOLWINDOW.0)
        } else {
            None
        };
        if let Some(w) = wanted {
            if w != ss.styleNew {
                tracing::debug!("WM_STYLECHANGING {}: {:#x} corrigé en {:#x}", if kind == GWL_STYLE.0 { "(style) " } else { "(style étendu) " }, ss.styleNew, w);
                ss.styleNew = w;
            }
        }
    }
    match msg {
        // Aucune zone non cliente : la zone cliente est toute la fenêtre.
        WM_NCCALCSIZE | WM_NCPAINT => return LRESULT(0),
        // `lparam = -1` : l'activation est traitée sans redessiner le cadre.
        // SAFETY : transmission au reste de la chaîne de sous-classes.
        WM_NCACTIVATE => return unsafe { DefSubclassProc(hwnd, msg, wparam, LPARAM(-1)) },
        _ => {}
    }
    // SAFETY : transmission inchangée au reste de la chaîne de sous-classes.
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// À appeler depuis le thread qui a créé la fenêtre (c'est le cas de `setup_dock_window`). Sans effet si déjà installé.
pub(super) fn install(h: HWND) {
    // SAFETY : `dock_subclass_proc` a la signature attendue et reste valide pendant toute la vie du processus.
    let ok = unsafe { SetWindowSubclass(h, Some(dock_subclass_proc), SUBCLASS_ID, 0) }.as_bool();
    if !ok {
        tracing::debug!("SetWindowSubclass refusé : le garde-fou de cadre n'est pas actif");
    }
}
