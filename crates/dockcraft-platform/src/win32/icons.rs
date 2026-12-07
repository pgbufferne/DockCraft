//! Icône embarquée par une fenêtre : résout d'abord les applications UWP / Store / WinUI 3
//! via `shell:AppsFolder\<AUMID>`, sinon `WM_GETICON` / icône de classe convertie via GDI.

use std::{ffi::c_void, mem::size_of, path::PathBuf};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, PROPERTYKEY, SIZE, WPARAM},
        Graphics::Gdi::{
            BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, GetObjectW, HBITMAP, HDC, HGDIOBJ, ReleaseDC,
        },
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree},
            Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
        },
        UI::{
            Shell::{
                BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellItem2, IShellItemImageFactory, KF_FLAG_DEFAULT, SHGetKnownFolderItem,
                PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow},
                SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY, SIIGBF_RESIZETOFIT,
            },
            WindowsAndMessaging::{
                EnumChildWindows, GCLP_HICON, GCLP_HICONSM, GetClassLongPtrW, GetIconInfo, GetWindowThreadProcessId, HICON, ICONINFO, SMTO_ABORTIFHUNG,
                SendMessageTimeoutW, WM_GETICON,
            },
        },
    },
    core::{BOOL, GUID, HSTRING, Interface, PCWSTR, PWSTR},
};

use crate::backend::IconImage;

const ICON_BIG: usize = 1;
const ICON_SMALL2: usize = 2;
const MAX_SIDE: i32 = 512;

fn aumid_to_icon(aumid: &str, size: i32) -> Option<IconImage> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let uri = HSTRING::from(format!("shell:AppsFolder\\{aumid}"));
    let factory: IShellItemImageFactory = unsafe { SHCreateItemFromParsingName(PCWSTR(uri.as_ptr()), None).ok()? };
    let hbmp = unsafe { factory.GetImage(SIZE { cx: size, cy: size }, SIIGBF_RESIZETOFIT).ok()? };

    let mut bm = BITMAP::default();
    let got = unsafe { GetObjectW(HGDIOBJ(hbmp.0), size_of::<BITMAP>() as i32, Some(&mut bm as *mut BITMAP as *mut c_void)) };
    let (bw, bh) = if got != 0 && bm.bmWidth > 0 && bm.bmHeight > 0 { (bm.bmWidth, bm.bmHeight) } else { (size, size) };

    let px = unsafe {
        let hdc = GetDC(None);
        let bits = read_bits(hdc, hbmp, bw, bh);
        ReleaseDC(None, hdc);
        let _ = DeleteObject(HGDIOBJ(hbmp.0));
        bits
    }?;
    Some(IconImage::from_argb32(bw as u32, bh as u32, &px))
}

fn hwnd_aumid_icon(h: HWND) -> Option<IconImage> {
    aumid_to_icon(&hwnd_aumid(h)?, 64)
}

/// AUMID lu sur la fenêtre elle-même ou, à défaut, sur l'une de ses fenêtres enfants.
fn hwnd_aumid(h: HWND) -> Option<String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    const PKEY_APPUSERMODEL_ID: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
        pid: 5,
    };
    let read_aumid = |target: HWND| -> Option<String> {
        let store: IPropertyStore = unsafe { SHGetPropertyStoreForWindow(target).ok()? };
        let prop = unsafe { store.GetValue(&PKEY_APPUSERMODEL_ID).ok()? };
        let s = prop.to_string().trim_matches('\0').trim().to_owned();
        (!s.is_empty()).then_some(s)
    };

    let mut aumid = read_aumid(h);
    if aumid.is_none() {
        unsafe extern "system" fn enum_child(child: HWND, lparam: LPARAM) -> BOOL {
            let out = unsafe { &mut *(lparam.0 as *mut Option<String>) };
            let store: Option<IPropertyStore> = unsafe { SHGetPropertyStoreForWindow(child).ok() };
            if let Some(st) = store
                && let Ok(prop) = unsafe { st.GetValue(&PKEY_APPUSERMODEL_ID) } {
                    let s = prop.to_string().trim_matches('\0').trim().to_owned();
                    if !s.is_empty() {
                        *out = Some(s);
                        return BOOL(0);
                    }
                }
            BOOL(1)
        }
        let _ = unsafe { EnumChildWindows(Some(h), Some(enum_child), LPARAM(&mut aumid as *mut Option<String> as isize)) };
    }
    aumid
}

fn pid_exe(pid: u32) -> Option<PathBuf> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
    }
}

fn uwp_pid_aumid_icon(h: HWND) -> Option<IconImage> {
    aumid_to_icon(&uwp_pid_aumid(h, true)?, 64)
}

/// AUMID du vrai processus derrière une fenêtre `ApplicationFrameHost`. Avec `allow_guess`, à défaut d'AUMID,
/// on déduit `Famille!App` du nom de famille du paquet : suffisant pour une icône, pas pour lancer l'application.
fn uwp_pid_aumid(h: HWND, allow_guess: bool) -> Option<String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetApplicationUserModelId(hprocess: windows::Win32::Foundation::HANDLE, applicationusermodelidlength: *mut u32, applicationusermodelid: *mut u16) -> i32;
        fn GetPackageFamilyName(hprocess: windows::Win32::Foundation::HANDLE, packagefamilynamelength: *mut u32, packagefamilyname: *mut u16) -> i32;
    }

    let mut parent_pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut parent_pid)) };
    let parent_exe = pid_exe(parent_pid)?;

    let mut target_pid = parent_pid;
    if parent_exe
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("ApplicationFrameHost.exe"))
    {
        struct Search {
            parent_pid: u32,
            found: Option<u32>,
        }
        unsafe extern "system" fn enum_child(child: HWND, lparam: LPARAM) -> BOOL {
            let state = unsafe { &mut *(lparam.0 as *mut Search) };
            let mut cpid = 0u32;
            unsafe { GetWindowThreadProcessId(child, Some(&mut cpid)) };
            if cpid != 0 && cpid != state.parent_pid {
                state.found = Some(cpid);
                return BOOL(0);
            }
            BOOL(1)
        }
        let mut search = Search { parent_pid, found: None };
        let _ = unsafe { EnumChildWindows(Some(h), Some(enum_child), LPARAM(&mut search as *mut Search as isize)) };
        if let Some(cpid) = search.found {
            target_pid = cpid;
        }
    }

    let aumid = unsafe {
        let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, target_pid).ok()?;
        let mut len = 0u32;
        let _ = GetApplicationUserModelId(hproc, &mut len, std::ptr::null_mut());
        let res = if len > 0 {
            let mut buf = vec![0u16; len as usize];
            if GetApplicationUserModelId(hproc, &mut len, buf.as_mut_ptr()) == 0 {
                Some(String::from_utf16_lossy(&buf[..(len as usize).saturating_sub(1)]))
            } else {
                None
            }
        } else {
            None
        };
        let res = if !allow_guess { res } else { res.or_else(|| {
            let mut plen = 0u32;
            let _ = GetPackageFamilyName(hproc, &mut plen, std::ptr::null_mut());
            if plen > 0 {
                let mut pbuf = vec![0u16; plen as usize];
                if GetPackageFamilyName(hproc, &mut plen, pbuf.as_mut_ptr()) == 0 {
                    let pfn = String::from_utf16_lossy(&pbuf[..(plen as usize).saturating_sub(1)]);
                    return Some(format!("{pfn}!App"));
                }
            }
            None
        }) };
        let _ = CloseHandle(hproc);
        res?
    };

    Some(aumid)
}

fn icon_handle(h: HWND) -> Option<HICON> {
    let ask = |kind: usize| -> Option<HICON> {
        let mut res = 0usize;
        let r = unsafe { SendMessageTimeoutW(h, WM_GETICON, WPARAM(kind), LPARAM(0), SMTO_ABORTIFHUNG, 50, Some(&mut res)) };
        (r.0 != 0 && res != 0).then_some(HICON(res as *mut c_void))
    };
    let class = |index| {
        let v = unsafe { GetClassLongPtrW(h, index) };
        (v != 0).then_some(HICON(v as *mut c_void))
    };
    ask(ICON_BIG).or_else(|| ask(ICON_SMALL2)).or_else(|| class(GCLP_HICON)).or_else(|| class(GCLP_HICONSM))
}

fn read_bits(hdc: HDC, bmp: HBITMAP, w: i32, h: i32) -> Option<Vec<u32>> {
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut buf = vec![0u32; (w * h) as usize];
    let lines = unsafe { GetDIBits(hdc, bmp, 0, h as u32, Some(buf.as_mut_ptr() as *mut c_void), &mut bmi, DIB_RGB_COLORS) };
    (lines != 0).then_some(buf)
}

fn convert(info: &ICONINFO) -> Option<IconImage> {
    if info.hbmColor.is_invalid() {
        return None;
    }
    let mut bm = BITMAP::default();
    let got = unsafe { GetObjectW(HGDIOBJ(info.hbmColor.0), size_of::<BITMAP>() as i32, Some(&mut bm as *mut BITMAP as *mut c_void)) };
    let (w, h) = (bm.bmWidth, bm.bmHeight);
    if got == 0 || w <= 0 || h <= 0 || w > MAX_SIDE || h > MAX_SIDE {
        return None;
    }
    let (color, mask) = unsafe {
        let hdc = GetDC(None);
        let color = read_bits(hdc, info.hbmColor, w, h);
        let mask = (!info.hbmMask.is_invalid()).then(|| read_bits(hdc, info.hbmMask, w, h)).flatten();
        ReleaseDC(None, hdc);
        (color, mask)
    };
    let mut px = color?;
    if px.iter().all(|p| p >> 24 == 0) {
        for (i, p) in px.iter_mut().enumerate() {
            let transparent = mask.as_ref().is_some_and(|m| m[i] & 0x00ff_ffff != 0);
            *p |= if transparent { 0 } else { 0xff00_0000 };
        }
    }
    Some(IconImage::from_argb32(w as u32, h as u32, &px))
}

pub(super) fn hicon_to_image(icon: HICON) -> Option<IconImage> {
    let mut info = ICONINFO::default();
    unsafe {
        GetIconInfo(icon, &mut info).ok()?;
        let image = convert(&info);
        if !info.hbmColor.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
        }
        if !info.hbmMask.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
        }
        image
    }
}

/// Vrai si la fenêtre pose elle-même une icône (`WM_SETICON` ou icône de classe) : sert à `toplevel.rs`
/// pour écarter les fenêtres dont le Dock n'aurait que l'icône générique à afficher.
pub(super) fn has_window_icon(h: HWND) -> bool {
    icon_handle(h).is_some()
}

/// Icône d'une application UWP / Store d'après son AUMID (`shell:AppsFolder\<AUMID>`), à la taille demandée.
pub(super) fn aumid_icon(aumid: &str, size_px: u32) -> Option<IconImage> {
    aumid_to_icon(aumid, size_px.clamp(16, 256) as i32)
}

/// Nom d'affichage d'une application UWP / Store (« Calculatrice »), tel que le shell le montre dans le menu
/// Démarrer ; `None` si le shell ne connaît pas cet AUMID (application désinstallée, par exemple).
pub(super) fn app_display_name(aumid: &str) -> Option<String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let uri = HSTRING::from(format!("shell:AppsFolder\\{aumid}"));
    let item: IShellItem = unsafe { SHCreateItemFromParsingName(PCWSTR(uri.as_ptr()), None).ok()? };
    unsafe { co_string(item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?) }
}

/// Copie une chaîne allouée par COM (terminée par un NUL), puis la libère. `None` si elle est vide.
///
/// # Safety
/// `p` doit être un pointeur valide renvoyé par COM, qui n'est plus utilisé ensuite.
unsafe fn co_string(p: PWSTR) -> Option<String> {
    let text = unsafe { p.to_string().ok() };
    unsafe { CoTaskMemFree(Some(p.0 as *const c_void)) };
    text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty())
}

/// Propriété `System.AppUserModel.ID` d'un élément du dossier « Applications » du shell.
const APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3), pid: 5 };

/// Applications UWP / Store (AUMID, nom d'affichage) que le shell liste dans le dossier virtuel « Applications », comme
/// le menu Démarrer. Seuls les AUMID de paquet (`Famille!Application`) sont gardés : les applications Win32 y figurent
/// aussi, mais ont déjà leur raccourci. À appeler sur un fil où COM peut être initialisé (voir `catalog::reload`).
pub(super) fn enumerate_store_apps() -> Vec<(String, String)> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let mut out = Vec::new();
    let folder: IShellItem = match unsafe { SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None) } {
        Ok(f) => f,
        Err(e) => {
            tracing::debug!("dossier « Applications » indisponible : {e}");
            return out;
        }
    };
    let items: windows::core::Result<IEnumShellItems> = unsafe { folder.BindToHandler(None, &BHID_EnumItems) };
    let Ok(items) = items else { return out };
    loop {
        let mut slot: [Option<IShellItem>; 1] = [None];
        let mut fetched = 0u32;
        if unsafe { items.Next(&mut slot, Some(&mut fetched)) }.is_err() || fetched == 0 {
            break;
        }
        let Some(item) = slot[0].take() else { break };
        if let Some(app) = store_app_of(&item) {
            out.push(app);
        }
    }
    out
}

fn store_app_of(item: &IShellItem) -> Option<(String, String)> {
    let item2: IShellItem2 = item.cast().ok()?;
    let aumid = unsafe { co_string(item2.GetString(&APP_USER_MODEL_ID).ok()?) }?;
    if !aumid.contains('!') {
        return None;
    }
    let name = unsafe { co_string(item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?) }?;
    Some((aumid, name))
}

/// AUMID **exact** de l'application d'une fenêtre (mêmes sources, dans le même ordre, que `window_icon`, sans
/// la déduction à partir du nom de famille) : sert à `toplevel.rs` pour identifier les applications UWP,
/// toutes hébergées par `ApplicationFrameHost.exe`, et à les lancer/épingler via `shell:AppsFolder`.
pub(super) fn window_aumid(h: HWND) -> Option<String> {
    hwnd_aumid(h).or_else(|| uwp_pid_aumid(h, false))
}

pub(super) fn window_icon(h: HWND, _min_size: u32) -> Option<IconImage> {
    if let Some(aumid_img) = hwnd_aumid_icon(h) {
        return Some(aumid_img);
    }
    if let Some(uwp_img) = uwp_pid_aumid_icon(h) {
    return Some(uwp_img);
    }
    if let Some(hicon) = icon_handle(h)
    && let Some(img) = hicon_to_image(hicon) {
    return Some(img);
    }
    None
}