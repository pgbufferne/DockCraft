//! Fenêtres de premier niveau : `EnumWindows` + filtre « façon Alt-Tab ».

use std::{
    collections::HashMap,
    ffi::c_void,
    mem::size_of,
    path::Path,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use dockcraft_core::{WindowId, WindowInfo};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, RECT},
        Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
        System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
        UI::WindowsAndMessaging::{
            EnumWindows, GA_ROOTOWNER, GW_OWNER, GWL_EXSTYLE, GetAncestor, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
            GetWindowThreadProcessId, HWND_TOP, IsHungAppWindow, IsIconic, IsWindow, IsWindowVisible, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
            WS_EX_TOPMOST,
        },
    },
    core::{BOOL, PWSTR},
};

use super::{APP_ID_SUFFIX, Inner, WindowsCatalog, hwnd, icons, id_of, lock, px};
use dockcraft_core::PxRect;

use crate::backend::{DesktopSnapshot, Result};

unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
    // SAFETY : `data` est le `&mut Vec<HWND>` passé par `top_level_windows`.
    unsafe { &mut *(data.0 as *mut Vec<HWND>) }.push(hwnd);
    BOOL(1)
}

fn top_level_windows() -> Vec<HWND> {
    let mut all: Vec<HWND> = Vec::new();
    // SAFETY : le pointeur vers `all` reste valide pendant l'appel, qui est synchrone.
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&mut all as *mut Vec<HWND> as isize)) };
    all
}

/// Remet les fenêtres (ordre donné du bas vers le haut) sans changer le focus.
///
/// On part du haut : la première est remontée, puis chaque suivante est glissée **sous** la précédente. Descendre
/// une fenêtre est toujours permis, alors que Windows peut refuser à un processus en arrière-plan d'en remonter une
/// au-dessus de la fenêtre active. Les appels sont synchrones pour que l'activation qui suit arrive après ; les
/// fenêtres figées sont ignorées pour ne pas bloquer l'UI, ainsi que les « toujours au-dessus », que l'aperçu ne
/// déplace pas (glisser une fenêtre sous l'une d'elles la rendrait elle aussi « toujours au-dessus »).
pub(super) fn restore_stacking(order: &[WindowId]) {
    let mut above = HWND_TOP;
    for id in order.iter().rev() {
        let h = hwnd(id.0);
        // SAFETY : appels Win32 sans pointeur ; un HWND périmé est écarté par `IsWindow`.
        unsafe {
            if !IsWindow(Some(h)).as_bool() || IsIconic(h).as_bool() || IsHungAppWindow(h).as_bool() || GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 {
                continue;
            }
            match SetWindowPos(h, Some(above), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) {
                Ok(()) => above = h,
                // Fenêtre élevée (administrateur), par exemple.
                Err(e) => tracing::debug!("réempilement refusé pour {:#x}: {e}", id.0),
            }
        }
    }
}

fn is_cloaked(h: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY : `cloaked` est un `u32` valide, de la taille annoncée.
    let r = unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut c_void, size_of::<u32>() as u32) };
    r.is_ok() && cloaked != 0
}

/// Position absolue et taille de la fenêtre **telle qu'elle apparaît** (sans l'ombre invisible que
/// `GetWindowRect` inclut sous Windows 10/11) ; `None` si elle est minimisée.
pub(super) fn visible_frame(h: HWND) -> Option<PxRect> {
    let mut r = RECT::default();
    // SAFETY : `r` est valide pour l'écriture, de la taille annoncée.
    unsafe {
        if IsIconic(h).as_bool() {
            return None;
        }
        if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut RECT as *mut c_void, size_of::<RECT>() as u32).is_err() {
            GetWindowRect(h, &mut r).ok()?;
        }
    }
    Some(px(r))
}

fn title(h: HWND) -> String {
    // SAFETY : le tampon a la taille annoncée (+1 pour le NUL).
    unsafe {
        let len = GetWindowTextLengthW(h);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(h, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

/// Nom de classe de la fenêtre (`CabinetWClass` pour une fenêtre de l'Explorateur de fichiers).
fn window_class(h: HWND) -> String {
    let mut buf = [0u16; 256];
    // SAFETY : le tampon est valide pour l'écriture.
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// Chemin complet de l'exécutable d'un processus.
fn process_exe(pid: u32) -> Option<String> {
    // SAFETY : le tampon et `len` sont valides ; le handle est fermé avant de sortir.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// Indique si l'exécutable embarque au moins une icône (élimine les services/pilotes sans icône propre).
fn exe_has_icon(exe: &str) -> bool {
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ExtractIconExW(lpszFile: *const u16, nIconIndex: i32, phiconLarge: *mut isize, phiconSmall: *mut isize, nIcons: u32) -> u32;
    }
    let wide: Vec<u16> = exe.encode_utf16().chain(std::iter::once(0)).collect();
    let count = unsafe { ExtractIconExW(wide.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0) };
    count > 0 && count != u32::MAX
}

/// Verdicts booléens coûteux à calculer (`ExtractIconExW` ouvre et parcourt le PE), mémorisés par clé.
/// Un « oui » est définitif ; un « non » expire vite (exécutable en cours de mise à jour, par exemple).
fn cached_verdict(key: &str, compute: impl FnOnce() -> bool) -> bool {
    static CACHE: OnceLock<Mutex<HashMap<String, (bool, Instant)>>> = OnceLock::new();
    const NEGATIVE_TTL: Duration = Duration::from_secs(30);
    let cache = CACHE.get_or_init(Default::default);
    let hit = lock(cache).get(key).copied();
    if let Some((verdict, at)) = hit
        && (verdict || at.elapsed() < NEGATIVE_TTL)
    {
        return verdict;
    }
    let verdict = compute();
    lock(cache).insert(key.to_owned(), (verdict, Instant::now()));
    verdict
}

/// `exe_has_icon` avec cache par chemin (appelé à chaque snapshot, pour chaque exécutable concerné).
fn exe_has_icon_cached(exe: &str) -> bool {
    cached_verdict(&exe.to_ascii_lowercase(), || exe_has_icon(exe))
}

/// Hôtes de console : leur exécutable a une icône, mais ce n'est pas celle de l'outil qu'ils affichent
/// (ex. `cargo-wix` lancé sans terminal ouvre une console `conhost`). Pour eux, seule l'icône posée
/// sur la fenêtre elle-même compte.
const CONSOLE_HOSTS: [&str; 2] = ["conhost", "openconsole"];

/// Une fenêtre sans entrée de catalogue n'a sa place dans le Dock que si on saura lui afficher une vraie
/// icône (sinon : icône générique blanche, puis fantôme dans les « dernières applications fermées »).
/// Les applications UWP / Store sont exemptées : leur icône ne vient pas de l'exécutable mais de l'AUMID
/// (cf. `icons.rs`), et l'exécutable de la Calculatrice ou de Photos n'embarque aucune icône.
fn has_own_icon(h: HWND, exe: Option<&str>) -> bool {
    let Some(exe) = exe else { return icons::has_window_icon(h) };
    let low = exe.to_ascii_lowercase();
    // 1. Hôte UWP (Calculatrice, Photos, Paramètres…) : icône résolue par AUMID.
    if low.ends_with("\\applicationframehost.exe") {
        return true;
    }
    // 2. Application empaquetée MSIX / Store / WinUI 3 (Terminal, Bloc-notes, Paint…) : icône dans le manifeste Appx.
    if low.contains("\\windowsapps\\") {
        return true;
    }
    // 3. Icône embarquée dans l'exécutable (verdict en cache), sauf pour les hôtes de console.
    let stem = Path::new(&low).file_stem().and_then(|s| s.to_str()).unwrap_or("");
    if !CONSOLE_HOSTS.contains(&stem) && exe_has_icon_cached(exe) {
        return true;
    }
    // 4. Dernier recours : l'application (ou la console) pose elle-même une icône sur sa fenêtre.
    icons::has_window_icon(h)
}

/// Clé stable d'une application UWP / Store d'après son AUMID (`Paquet_hash!App` → `Paquet`). On ne garde
/// que le nom du paquet : les deux sources d'AUMID de `icons.rs` s'accordent dessus, alors que la partie
/// après `!` peut différer (`App` par défaut quand seul le nom de famille du paquet est connu).
fn uwp_app_key(aumid: &str) -> String {
    let family = aumid.split('!').next().unwrap_or(aumid);
    family.rsplit_once('_').map_or(family, |(name, _publisher)| name).to_owned()
}

/// AUMID exact de l'application d'une fenêtre hébergée par `ApplicationFrameHost.exe`. Sans lui, Paramètres,
/// Calculatrice, Photos… partagent le même exécutable (« ApplicationFrameHost ») et l'UI les fusionne en un seul
/// groupe, sans nom ni icône propres, impossible à épingler.
/// Le résultat est mémorisé par fenêtre : l'identité d'une application ne change pas pendant la vie de son
/// cadre (le groupe ne doit pas changer d'identifiant quand la fenêtre est réduite), et un `HWND` embarque un
/// compteur d'unicité (pas de collision en pratique).
fn uwp_aumid(h: HWND) -> Option<String> {
    static CACHE: OnceLock<Mutex<HashMap<u64, String>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let key = id_of(h);
    if let Some(known) = lock(cache).get(&key) {
        return Some(known.clone());
    }
    let aumid = icons::window_aumid(h)?;
    let mut map = lock(cache);
    if map.len() > 512 {
        map.clear();
    }
    map.insert(key, aumid.clone());
    Some(aumid)
}

fn is_frame_host(exe: &str) -> bool {
    exe.to_ascii_lowercase().ends_with("\\applicationframehost.exe")
}

/// Chemin de notre propre exécutable : toute fenêtre d'un processus `dockcraft` (même autre que le nôtre,
/// ex. un panneau de menu lancé à part) est exclue du Dock.
fn own_exe() -> Option<&'static str> {
    static EXE: OnceLock<Option<String>> = OnceLock::new();
    EXE.get_or_init(|| std::env::current_exe().ok().map(|p| p.to_string_lossy().into_owned())).as_deref()
}

/// `None` pour les fenêtres qui n'ont pas leur place dans un Dock : invisibles, « cloaked » (autre
/// bureau virtuel, application UWP suspendue), fenêtres outil, fenêtres possédées, sans titre,
/// appartenant à DockCraft lui-même, ou sans icône propre hors menu Démarrer (cf. `has_own_icon`).
fn read_window(h: HWND, catalog: &WindowsCatalog) -> Option<WindowInfo> {
    // SAFETY : appels Win32 sur des valeurs ; `pid` est valide pour l'écriture.
    unsafe {
        if !IsWindowVisible(h).as_bool() || is_cloaked(h) {
            return None;
        }
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        let app_window = ex & WS_EX_APPWINDOW.0 != 0;
        if ex & WS_EX_TOOLWINDOW.0 != 0 && !app_window {
            return None;
        }
        let owned = GetWindow(h, GW_OWNER).map(|o| !o.0.is_null()).unwrap_or(false);
        if owned && !app_window {
            return None;
        }
        let title = title(h);
        if title.is_empty() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let exe = process_exe(pid);
        let is_own = pid == std::process::id() || exe.as_deref().zip(own_exe()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
        if is_own {
            let is_prefs = dockcraft_core::i18n::is_prefs_title(&title);
            if !is_prefs {
                return None;
            }
        }

        // Les fenêtres de dossiers appartiennent à `explorer.exe` (un hôte) : on les reconnaît à leur classe.
        // Les applications UWP partagent toutes l'hôte `ApplicationFrameHost` : on les distingue par leur AUMID.
        let uwp = if exe.as_deref().is_some_and(is_frame_host) { uwp_aumid(h) } else { None };
        let entry = if window_class(h) == "CabinetWClass" {
            catalog.file_explorer()
        } else if let Some(aumid) = uwp.as_deref() {
            catalog.uwp_entry(aumid)
        } else {
            exe.as_deref().and_then(|p| catalog.resolve_exe(Path::new(p)))
        };

        // Sauf les raccourcis du menu Démarrer (icône du raccourci), on n'affiche la fenêtre que si le Dock saura en
        // tirer une vraie icône. `resolve_exe` fabrique une entrée synthétique pour tout exécutable inconnu : tester
        // seulement `entry.is_none()` ne couvrirait que les hôtes, pas un outil sans icône comme `cargo-wix`.
        let from_start_menu = entry.as_ref().is_some_and(|e| e.id.ends_with(APP_ID_SUFFIX));
        if !from_start_menu && !has_own_icon(h, exe.as_deref()) {
            tracing::debug!("fenêtre ignorée (aucune icône propre) : {title:?} — {exe:?}");
            return None;
        }
        let app_id = entry.map(|e| e.id.clone());
        let exe_stem = exe.as_deref().and_then(|p| Path::new(p).file_stem().map(|s| s.to_string_lossy().into_owned()));
        // UWP sans entrée (AUMID inconnu du shell) : au moins un `wm_class` propre au paquet, pour ne pas fusionner les groupes.
        let wm_class = match uwp.as_deref() {
            Some(aumid) => Some(uwp_app_key(aumid)),
            None => exe_stem,
        };
        Some(WindowInfo { id: WindowId(id_of(h)), title, wm_class, app_id, pid: (pid != 0).then_some(pid), minimized: IsIconic(h).as_bool(), ..Default::default() })
    }
}

/// Exécutable d'une fenêtre invisible susceptible de trahir une application en arrière-plan
/// (ni fenêtre outil, ni DockCraft lui-même).
fn hidden_window_exe(h: HWND, self_pid: u32, own: Option<&str>) -> Option<String> {
    if unsafe { IsWindowVisible(h).as_bool() } {
        return None;
    }
    let ex = unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) } as u32;
    if ex & WS_EX_TOOLWINDOW.0 != 0 && ex & WS_EX_APPWINDOW.0 == 0 {
        return None;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    if pid == 0 || pid == self_pid {
        return None;
    }
    let exe = process_exe(pid)?;
    if own.is_some_and(|b| exe.eq_ignore_ascii_case(b)) {
        return None;
    }
    Some(exe)
}

/// Composants système Windows et sous-processus auxiliaires (chemin en minuscules).
fn is_system_or_helper(exe_low: &str) -> bool {
    let stem = Path::new(exe_low).file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let is_sys_uwp = exe_low.contains("\\windowsapps\\microsoftwindows.")
        || exe_low.contains("\\windowsapps\\microsoft.ui.")
        || exe_low.contains("\\windowsapps\\microsoft.webview")
        || exe_low.contains("\\windowsapps\\microsoft.sechealthui")
        || exe_low.contains("\\windowsapps\\microsoft.screensketch");
    exe_low.starts_with("c:\\windows\\")
        || is_sys_uwp
        || exe_low.ends_with("\\explorer.exe")
        || ["helper", "webview", "crashpad", "updater", "update", "service", "agent", "broker", "unins", "setup", "redist"].iter().any(|kw| stem.contains(kw))
}

/// La fenêtre au premier plan peut être une fenêtre possédée (boîte de dialogue) : on remonte au propriétaire.
fn active_window(windows: &[WindowInfo]) -> Option<WindowId> {
    // SAFETY : appels Win32 sans pointeur de sortie.
    let (fg, root) = unsafe {
        let fg = GetForegroundWindow();
        (fg, GetAncestor(fg, GA_ROOTOWNER))
    };
    [id_of(fg), id_of(root)].into_iter().find(|id| windows.iter().any(|w| w.id.0 == *id)).map(WindowId)
}

impl Inner {
    /// `EnumWindows` parcourt l'ordre Z du haut vers le bas : on le renverse.
    pub(super) fn stacking_order(&self) -> Vec<WindowId> {
        let mut order: Vec<WindowId> = top_level_windows().into_iter().filter_map(|h| read_window(h, &self.index)).filter(|w| !w.minimized).map(|w| w.id).collect();
        order.reverse();
        order
    }

    pub(super) fn snapshot(&self) -> Result<DesktopSnapshot> {
        // On garde la liste brute : les fenêtres invisibles (systray) sont utiles pour détecter
        // les applications en arrière-plan, même si `read_window` les rejette.
        let all_hwnds = top_level_windows();
        let mut windows: Vec<WindowInfo> = all_hwnds.iter().filter_map(|&h| read_window(h, &self.index)).collect();

        let background_apps = self.background_apps(&all_hwnds, &windows);
        self.sort_by_first_seen(&mut windows);

        let active = active_window(&windows);
        let active_geometry = active.and_then(|id| windows.iter().find(|w| w.id == id)).and_then(|w| visible_frame(hwnd(w.id.0)));
        Ok(DesktopSnapshot { windows, active, active_geometry, background_apps })
    }

    /// Applications tournant en arrière-plan / systray : uniquement les vraies applications
    /// utilisateur (hors composants système Windows et sous-processus helpers).
    fn background_apps(&self, all_hwnds: &[HWND], windows: &[WindowInfo]) -> Vec<String> {
        let visible_apps: std::collections::HashSet<String> = windows.iter().filter_map(|w| w.app_id.clone()).collect();
        let mut visible_exes: std::collections::HashSet<String> = std::collections::HashSet::new();
        for w in windows.iter() {
            if let Some(pid) = w.pid
                && let Some(exe) = process_exe(pid)
            {
                visible_exes.insert(exe.to_ascii_lowercase());
            }
        }

        let mut bg_set = std::collections::HashSet::new();
        let mut seen_bg_exes = std::collections::HashSet::new();
        let self_pid = std::process::id();
        let own = own_exe();

        for &h in all_hwnds {
            let Some(exe) = hidden_window_exe(h, self_pid, own) else { continue };
            let exe_low = exe.to_ascii_lowercase();
            if visible_exes.contains(&exe_low) || !seen_bg_exes.insert(exe_low.clone()) {
                continue;
            }
            if is_system_or_helper(&exe_low) || !exe_has_icon_cached(&exe) {
                continue;
            }

            // Seulement maintenant (sur un vrai exécutable tiers ayant une icône) on vérifie qu'il a une fenêtre nommée.
            let win_title = title(h);
            if win_title.is_empty() || matches!(win_title.as_str(), "Default IME" | "MSCTFIME UI") || win_title.starts_with("GDI+ Window") {
                continue;
            }

            if let Some(entry) = self.index.resolve_exe(Path::new(&exe)) {
                let is_start_menu_app = entry.id.to_ascii_lowercase().ends_with(".lnk") || entry.id.eq_ignore_ascii_case("ms-teams.exe");
                if !visible_apps.contains(&entry.id) && is_start_menu_app {
                    bg_set.insert(entry.id.clone());
                }
            }
        }

        let mut background_apps: Vec<String> = bg_set.into_iter().collect();
        background_apps.sort();
        background_apps
    }

    /// Ordre stable : première apparition (et non ordre Z).
    fn sort_by_first_seen(&self, windows: &mut [WindowInfo]) {
        let mut seen = lock(&self.seen);
        seen.retain(|id| windows.iter().any(|w| w.id.0 == *id));
        for w in windows.iter() {
            if !seen.contains(&w.id.0) {
                seen.push(w.id.0);
            }
        }
        windows.sort_by_key(|w| seen.iter().position(|s| *s == w.id.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uwp_keys_keep_only_the_package_name() {
        assert_eq!(uwp_app_key("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"), "Microsoft.WindowsCalculator");
        assert_eq!(uwp_app_key("windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel"), "windows.immersivecontrolpanel");
        assert_eq!(uwp_app_key("SansEditeur"), "SansEditeur");
    }

    #[test]
    fn frame_host_is_recognised_by_path() {
        assert!(is_frame_host(r"C:\Windows\System32\ApplicationFrameHost.exe"));
        assert!(!is_frame_host(r"C:\Windows\explorer.exe"));
    }
}
