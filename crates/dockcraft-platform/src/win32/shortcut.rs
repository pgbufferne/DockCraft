//! Lecture d'un raccourci `.lnk` : `IShellLinkW` + `IPersistFile` (COM).
//!
//! COM doit être initialisé sur le fil appelant ([`ComGuard`]). Les index sont construits sur un fil
//! dédié en mode « appartement » (STA) : le fil principal appartient à winit, qui initialise OLE lui-même.

use std::{
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use windows::{
    Win32::{
        System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, STGM_READ},
        UI::Shell::{IShellLinkW, ShellLink},
    },
    core::{Interface, PCWSTR},
};

/// Ce que le Dock retient d'un raccourci.
#[derive(Debug, Clone, Default)]
pub(super) struct Shortcut {
    /// Cible du raccourci ; `None` pour les raccourcis « annoncés » (MSI) ou sans cible de fichier.
    pub target: Option<PathBuf>,
    pub arguments: String,
    pub working_dir: Option<PathBuf>,
    pub description: Option<String>,
    /// Emplacement d'icône explicite : (fichier, indice).
    pub icon: Option<(PathBuf, i32)>,
}

/// COM initialisé tant que la valeur vit.
pub(super) struct ComGuard;

impl ComGuard {
    pub(super) fn new() -> Option<Self> {
        // SAFETY : appel sans pointeur ; `CoUninitialize` est appelé dans `Drop` si l'initialisation a réussi.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok().then_some(Self)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        // SAFETY : apparié avec le `CoInitializeEx` réussi de `new`.
        unsafe { CoUninitialize() };
    }
}

pub(super) fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn from_buf(b: &[u16]) -> String {
    let len = b.iter().position(|c| *c == 0).unwrap_or(b.len());
    String::from_utf16_lossy(&b[..len])
}

/// Développe les `%VARIABLE%` (les chemins d'icône des raccourcis en contiennent souvent).
pub(super) fn expand_env(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => match std::env::var(&after[..end]) {
                Ok(v) if end > 0 => out.push_str(&v),
                _ => out.push_str(&rest[start..start + end + 2]),
            },
            None => {
                out.push_str(&rest[start..]);
                return out;
            }
        }
        rest = &after[after.find('%').map_or(after.len(), |e| e + 1)..];
    }
    out.push_str(rest);
    out
}

fn non_empty(s: String) -> Option<String> {
    let s = s.trim().to_owned();
    (!s.is_empty()).then_some(s)
}

pub(super) fn read(link_path: &Path) -> Option<Shortcut> {
    // SAFETY : les tampons sont valides pendant les appels ; les interfaces COM sont libérées par `Drop`.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        let wpath = wide(link_path.as_os_str());
        file.Load(PCWSTR(wpath.as_ptr()), STGM_READ).ok()?;

        let mut buf = [0u16; 1024];
        let mut get = |f: &mut dyn FnMut(&mut [u16]) -> windows::core::Result<()>| -> Option<String> {
            buf.fill(0);
            f(&mut buf).ok()?;
            non_empty(from_buf(&buf))
        };

        let target = get(&mut |b| link.GetPath(b, std::ptr::null_mut(), 0)).map(|s| PathBuf::from(expand_env(&s)));
        let arguments = get(&mut |b| link.GetArguments(b)).unwrap_or_default();
        let working_dir = get(&mut |b| link.GetWorkingDirectory(b)).map(|s| PathBuf::from(expand_env(&s)));
        let description = get(&mut |b| link.GetDescription(b));

        let mut index = 0i32;
        let icon_file = get(&mut |b| link.GetIconLocation(b, &mut index));
        let icon = icon_file.map(|f| (PathBuf::from(expand_env(&f)), index));

        Some(Shortcut { target, arguments, working_dir, description, icon })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_expansion() {
        // SAFETY : test mono-fil, variable propre à ce test.
        unsafe { std::env::set_var("DOCKCRAFT_TEST_VAR", "C:\\X") };
        assert_eq!(expand_env("%DOCKCRAFT_TEST_VAR%\\a.dll"), "C:\\X\\a.dll");
        assert_eq!(expand_env("100%"), "100%");
        assert_eq!(expand_env("%INCONNUE_DOCKCRAFT%\\b"), "%INCONNUE_DOCKCRAFT%\\b");
        assert_eq!(expand_env("sans variable"), "sans variable");
    }
}
