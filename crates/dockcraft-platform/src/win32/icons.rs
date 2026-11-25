//! Icône embarquée par une fenêtre : `WM_GETICON`, sinon l'icône de classe, convertie via GDI.

use std::{ffi::c_void, mem::size_of};

use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    Graphics::Gdi::{BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, GetObjectW, HBITMAP, HDC, HGDIOBJ, ReleaseDC},
    UI::WindowsAndMessaging::{GCLP_HICON, GCLP_HICONSM, GetClassLongPtrW, GetIconInfo, HICON, ICONINFO, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_GETICON},
};

use crate::backend::IconImage;

const ICON_BIG: usize = 1;
const ICON_SMALL2: usize = 2;
const MAX_SIDE: i32 = 512;

fn icon_handle(h: HWND) -> Option<HICON> {
    let ask = |kind: usize| -> Option<HICON> {
        let mut res = 0usize;
        // SAFETY : `res` est valide pour l'écriture ; le délai évite de rester bloqué sur une application figée.
        let r = unsafe { SendMessageTimeoutW(h, WM_GETICON, WPARAM(kind), LPARAM(0), SMTO_ABORTIFHUNG, 50, Some(&mut res)) };
        (r.0 != 0 && res != 0).then(|| HICON(res as *mut c_void))
    };
    let class = |index| {
        // SAFETY : appel Win32 sans pointeur.
        let v = unsafe { GetClassLongPtrW(h, index) };
        (v != 0).then(|| HICON(v as *mut c_void))
    };
    ask(ICON_BIG).or_else(|| ask(ICON_SMALL2)).or_else(|| class(GCLP_HICON)).or_else(|| class(GCLP_HICONSM))
}

/// Pixels `0xAARRGGBB` (alpha non prémultiplié) d'une bitmap, ligne du haut en premier.
fn read_bits(hdc: HDC, bmp: HBITMAP, w: i32, h: i32) -> Option<Vec<u32>> {
    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h, // négatif : de haut en bas
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let mut buf = vec![0u32; (w * h) as usize];
    // SAFETY : `buf` contient `w × h` pixels de 32 bits, comme annoncé dans `bmi`.
    let lines = unsafe { GetDIBits(hdc, bmp, 0, h as u32, Some(buf.as_mut_ptr() as *mut c_void), &mut bmi, DIB_RGB_COLORS) };
    (lines != 0).then_some(buf)
}

fn convert(info: &ICONINFO) -> Option<IconImage> {
    if info.hbmColor.is_invalid() {
        return None; // icône monochrome : rare, laissée au repli du thème
    }
    let mut bm = BITMAP::default();
    // SAFETY : `bm` est valide pour l'écriture, de la taille annoncée.
    let got = unsafe { GetObjectW(HGDIOBJ(info.hbmColor.0), size_of::<BITMAP>() as i32, Some(&mut bm as *mut BITMAP as *mut c_void)) };
    let (w, h) = (bm.bmWidth, bm.bmHeight);
    if got == 0 || w <= 0 || h <= 0 || w > MAX_SIDE || h > MAX_SIDE {
        return None;
    }
    // SAFETY : DC de l'écran, libéré avant de sortir ; les bitmaps ne sont sélectionnées dans aucun DC.
    let (color, mask) = unsafe {
        let hdc = GetDC(None);
        let color = read_bits(hdc, info.hbmColor, w, h);
        let mask = (!info.hbmMask.is_invalid()).then(|| read_bits(hdc, info.hbmMask, w, h)).flatten();
        ReleaseDC(None, hdc);
        (color, mask)
    };
    let mut px = color?;
    // Les anciennes icônes (sans canal alpha) : la transparence vient du masque (blanc = transparent).
    if px.iter().all(|p| p >> 24 == 0) {
        for (i, p) in px.iter_mut().enumerate() {
            let transparent = mask.as_ref().is_some_and(|m| m[i] & 0x00ff_ffff != 0);
            *p |= if transparent { 0 } else { 0xff00_0000 };
        }
    }
    Some(IconImage::from_argb32(w as u32, h as u32, &px))
}

/// Convertit une icône en image RGBA prémultipliée. L'icône reste la propriété de l'appelant.
pub(super) fn hicon_to_image(icon: HICON) -> Option<IconImage> {
    let mut info = ICONINFO::default();
    // SAFETY : `info` est valide ; les bitmaps renvoyées nous appartiennent et sont supprimées ci-dessous.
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

pub(super) fn window_icon(h: HWND, _min_size: u32) -> Option<IconImage> {
    hicon_to_image(icon_handle(h)?)
}
