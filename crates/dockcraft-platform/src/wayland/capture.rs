//! Miniatures de fenêtres (`window_thumbnail`) : `ext-image-copy-capture-v1` avec
//! `ext-foreign-toplevel-image-capture-source-v1`, protocoles standards (sway ≥ 1.11, Hyprland, KWin, niri, labwc…).
//!
//! La liste des fenêtres du dock vient de `zwlr_foreign_toplevel_management_v1` (états, actions) ; la capture, elle, a besoin de
//! poignées `ext_foreign_toplevel_handle_v1` (`ext-foreign-toplevel-list-v1`). Les deux listes n'ont pas d'identifiant commun :
//! on les rapproche par `(app_id, titre)`, puis par rang d'apparition quand plusieurs fenêtres se ressemblent ([`match_ext`]).
//!
//! Un appel = une session de capture éphémère, créée depuis le thread appelant ; les événements sont traités par le thread
//! Wayland, qui remplit un tampon `wl_shm` puis rend les pixels par un canal. Sans les protocoles, ou si la fenêtre n'est pas
//! capturable (réduite, refus du compositeur, délai dépassé) : `Ok(None)` et l'UI affiche son repli.

use super::compat::err_connection;
use super::shared::{Inner, Shared};
use super::state::State;
use crate::backend::{IconImage, Result};
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::foreign_toplevel_list::{ForeignToplevelList, ForeignToplevelListHandler};
use smithay_client_toolkit::globals::GlobalData;
use smithay_client_toolkit::reexports::client::globals::GlobalList;
use smithay_client_toolkit::reexports::client::protocol::{wl_buffer::WlBuffer, wl_shm};
use smithay_client_toolkit::reexports::client::{Connection, Proxy, QueueHandle, WEnum};
use smithay_client_toolkit::reexports::protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1;
use smithay_client_toolkit::reexports::protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1, ext_image_capture_source_v1::ExtImageCaptureSourceV1,
};
use smithay_client_toolkit::reexports::protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
    ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};
use smithay_client_toolkit::shm::raw::RawPool;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// Délai maximal d'une capture (création de session, copie, retour des pixels).
const TIMEOUT: Duration = Duration::from_millis(1500);

/// Les gestionnaires de capture liés au démarrage ; `None` si le compositeur n'annonce pas les deux.
pub struct Captures {
    sources: ExtForeignToplevelImageCaptureSourceManagerV1,
    copy: ExtImageCopyCaptureManagerV1,
}

impl Captures {
    pub fn bind(globals: &GlobalList, qh: &QueueHandle<State>) -> Option<Self> {
        let sources = globals.bind::<ExtForeignToplevelImageCaptureSourceManagerV1, _, _>(qh, 1..=1, GlobalData).ok()?;
        let copy = globals.bind::<ExtImageCopyCaptureManagerV1, _, _>(qh, 1..=1, GlobalData).ok()?;
        Some(Self { sources, copy })
    }
}

// Gestionnaires et sources : aucun événement.
impl Dispatch2<ExtForeignToplevelImageCaptureSourceManagerV1, State> for GlobalData {
    fn event(&self, _: &mut State, _: &ExtForeignToplevelImageCaptureSourceManagerV1, event: <ExtForeignToplevelImageCaptureSourceManagerV1 as Proxy>::Event, _: &Connection, _: &QueueHandle<State>) {
        let _ = event; // aucun événement défini par le protocole
    }
}
impl Dispatch2<ExtImageCopyCaptureManagerV1, State> for GlobalData {
    fn event(&self, _: &mut State, _: &ExtImageCopyCaptureManagerV1, event: <ExtImageCopyCaptureManagerV1 as Proxy>::Event, _: &Connection, _: &QueueHandle<State>) {
        let _ = event; // aucun événement défini par le protocole
    }
}
impl Dispatch2<ExtImageCaptureSourceV1, State> for GlobalData {
    fn event(&self, _: &mut State, _: &ExtImageCaptureSourceV1, event: <ExtImageCaptureSourceV1 as Proxy>::Event, _: &Connection, _: &QueueHandle<State>) {
        let _ = event; // aucun événement défini par le protocole
    }
}

// ── fenêtres `ext-foreign-toplevel-list` ──────────────────────────────────────────────────────

/// Une fenêtre vue par `ext-foreign-toplevel-list-v1`, recopiée dans l'état partagé pour les appels d'autres threads.
pub struct ExtToplevel {
    /// Ordre d'apparition.
    pub seq: u64,
    pub handle: ExtForeignToplevelHandleV1,
    pub app_id: String,
    pub title: String,
}

impl State {
    fn mirror_ext(&mut self, handle: &ExtForeignToplevelHandleV1) {
        let Some(info) = self.ext_list.info(handle) else { return };
        let mut g = self.inner.lock();
        match g.ext_toplevels.iter_mut().find(|t| &t.handle == handle) {
            Some(t) => {
                t.app_id = info.app_id;
                t.title = info.title;
            }
            None => {
                g.ext_next += 1;
                let seq = g.ext_next;
                g.ext_toplevels.push(ExtToplevel { seq, handle: handle.clone(), app_id: info.app_id, title: info.title });
            }
        }
    }
}

impl ForeignToplevelListHandler for State {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelList {
        &mut self.ext_list
    }

    fn new_toplevel(&mut self, _: &Connection, _: &QueueHandle<Self>, handle: ExtForeignToplevelHandleV1) {
        self.mirror_ext(&handle);
    }

    fn update_toplevel(&mut self, _: &Connection, _: &QueueHandle<Self>, handle: ExtForeignToplevelHandleV1) {
        self.mirror_ext(&handle);
    }

    fn toplevel_closed(&mut self, _: &Connection, _: &QueueHandle<Self>, handle: ExtForeignToplevelHandleV1) {
        self.inner.lock().ext_toplevels.retain(|t| t.handle != handle);
    }
}

/// Rapproche une fenêtre de la liste `zwlr` d'une fenêtre de la liste `ext`. `wlr` / `ext` : `(clé, app_id, titre)` dans
/// l'ordre d'apparition. Même `(app_id, titre)` : on prend la fenêtre de même rang parmi les semblables (les deux listes
/// sont énumérées dans le même ordre) ; titre différent (il a changé entre les deux listes) : même `app_id` si c'est la seule.
pub fn match_ext(wlr: &[(u64, &str, &str)], ext: &[(u64, &str, &str)], target: u64) -> Option<u64> {
    let &(_, app_id, title) = wlr.iter().find(|w| w.0 == target)?;
    let same_wlr: Vec<_> = wlr.iter().filter(|w| w.1 == app_id && w.2 == title).collect();
    let same_ext: Vec<_> = ext.iter().filter(|e| e.1 == app_id && e.2 == title).collect();
    if !same_ext.is_empty() {
        let rank = same_wlr.iter().position(|w| w.0 == target)?;
        return same_ext.get(rank.min(same_ext.len() - 1)).map(|e| e.0);
    }
    let by_app: Vec<_> = ext.iter().filter(|e| e.1 == app_id).collect();
    (by_app.len() == 1).then(|| by_app[0].0)
}

fn ext_handle_for(g: &Shared, window: u64) -> Option<ExtForeignToplevelHandleV1> {
    let wlr: Vec<(u64, &str, &str)> = g.toplevels.iter().map(|t| (t.id, t.current.app_id.as_str(), t.current.title.as_str())).collect();
    let ext: Vec<(u64, &str, &str)> = g.ext_toplevels.iter().map(|t| (t.seq, t.app_id.as_str(), t.title.as_str())).collect();
    let seq = match_ext(&wlr, &ext, window)?;
    g.ext_toplevels.iter().find(|t| t.seq == seq).map(|t| t.handle.clone())
}

// ── capture ─────────────────────────────────────────────────────────────────────────────────

/// Pixels bruts rendus par le compositeur.
struct Shot {
    width: u32,
    height: u32,
    format: wl_shm::Format,
    data: Vec<u8>,
}

#[derive(Default)]
struct Work {
    size: Option<(u32, u32)>,
    /// Format choisi parmi ceux que le compositeur annonce, avec son rang de préférence (0 = le meilleur).
    format: Option<(wl_shm::Format, usize)>,
    pool: Option<RawPool>,
    buffer: Option<WlBuffer>,
    frame: Option<ExtImageCopyCaptureFrameV1>,
}

struct Capture {
    tx: Mutex<Option<Sender<std::result::Result<Shot, String>>>>,
    work: Mutex<Work>,
}

impl Capture {
    fn work(&self) -> MutexGuard<'_, Work> {
        self.work.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Rend le résultat (une seule fois).
    fn finish(&self, result: std::result::Result<Shot, String>) {
        if let Some(tx) = self.tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = tx.send(result);
        }
    }
}

/// Données utilisateur de la session et de ses images (type local : `Dispatch2` ne peut pas l'être sur un `Arc`).
struct CaptureData(Arc<Capture>);

/// Données du `wl_buffer` (aucun événement utile : le tampon n'est utilisé qu'une fois).
struct CaptureBuffer;

impl Dispatch2<WlBuffer, State> for CaptureBuffer {
    fn event(&self, _: &mut State, _: &WlBuffer, _: <WlBuffer as Proxy>::Event, _: &Connection, _: &QueueHandle<State>) {}
}

/// Rang de préférence d'un format `wl_shm` : ceux qu'on sait convertir (couleurs 8 bits, little-endian).
fn format_rank(format: wl_shm::Format) -> Option<usize> {
    [wl_shm::Format::Argb8888, wl_shm::Format::Xrgb8888, wl_shm::Format::Abgr8888, wl_shm::Format::Xbgr8888].iter().position(|f| *f == format)
}

impl Dispatch2<ExtImageCopyCaptureSessionV1, State> for CaptureData {
    fn event(&self, state: &mut State, session: &ExtImageCopyCaptureSessionV1, event: ext_image_copy_capture_session_v1::Event, _: &Connection, qh: &QueueHandle<State>) {
        use ext_image_copy_capture_session_v1::Event as E;
        match event {
            E::BufferSize { width, height } => self.0.work().size = Some((width, height)),
            E::ShmFormat { format: WEnum::Value(format) } => {
                let mut work = self.0.work();
                if let Some(rank) = format_rank(format)
                    && work.format.is_none_or(|(_, best)| rank < best)
                {
                    work.format = Some((format, rank));
                }
            }
            // Les contraintes sont complètes : on prépare le tampon et on demande l'image (une seule fois).
            E::Done => {
                if self.0.work().frame.is_none() {
                    self.start(state, session, qh);
                }
            }
            E::Stopped => self.0.finish(Err("session de capture arrêtée".into())),
            _ => {}
        }
    }
}

impl CaptureData {
    fn start(&self, state: &State, session: &ExtImageCopyCaptureSessionV1, qh: &QueueHandle<State>) {
        let (size, format) = {
            let work = self.0.work();
            (work.size, work.format)
        };
        let (Some((width, height)), Some((format, _))) = (size, format) else {
            return self.0.finish(Err("le compositeur n'annonce pas de tampon wl_shm utilisable".into()));
        };
        let stride = width as usize * 4;
        let mut pool = match RawPool::new(stride * height as usize, &state.shm) {
            Ok(pool) => pool,
            Err(e) => return self.0.finish(Err(format!("wl_shm: {e}"))),
        };
        let buffer = pool.create_buffer(0, width as i32, height as i32, stride as i32, format, CaptureBuffer, qh);
        let frame = session.create_frame(qh, CaptureData(self.0.clone()));
        frame.attach_buffer(&buffer);
        frame.damage_buffer(0, 0, width as i32, height as i32);
        frame.capture();
        let mut work = self.0.work();
        work.pool = Some(pool);
        work.buffer = Some(buffer);
        work.frame = Some(frame);
    }
}

impl Dispatch2<ExtImageCopyCaptureFrameV1, State> for CaptureData {
    fn event(&self, _: &mut State, _: &ExtImageCopyCaptureFrameV1, event: ext_image_copy_capture_frame_v1::Event, _: &Connection, _: &QueueHandle<State>) {
        use ext_image_copy_capture_frame_v1::Event as E;
        match event {
            E::Ready => {
                let mut work = self.0.work();
                let (Some((width, height)), Some((format, _))) = (work.size, work.format) else { return };
                let len = width as usize * 4 * height as usize;
                let Some(pool) = work.pool.as_mut() else { return };
                let data = pool.mmap()[..len].to_vec();
                drop(work);
                self.0.finish(Ok(Shot { width, height, format, data }));
            }
            E::Failed { reason } => self.0.finish(Err(format!("capture refusée par le compositeur ({reason:?})"))),
            _ => {}
        }
    }
}

/// Miniature de la fenêtre `window` (id du backend), au plus `max_w` × `max_h`, en RGBA 8 bits alpha prémultiplié.
pub fn thumbnail(inner: &Arc<Inner>, window: u64, max_w: u32, max_h: u32) -> Result<Option<IconImage>> {
    let Some(captures) = &inner.capture else { return Ok(None) };
    let handle = ext_handle_for(&inner.lock(), window);
    let Some(handle) = handle else {
        tracing::debug!("miniature : fenêtre {window} introuvable dans ext-foreign-toplevel-list");
        return Ok(None);
    };

    let (tx, rx) = mpsc::channel();
    let capture = Arc::new(Capture { tx: Mutex::new(Some(tx)), work: Mutex::new(Work::default()) });
    let source = captures.sources.create_source(&handle, &inner.qh, GlobalData);
    let session = captures.copy.create_session(&source, Options::empty(), &inner.qh, CaptureData(capture.clone()));
    source.destroy();
    inner.conn.flush().map_err(err_connection)?;

    let result = rx.recv_timeout(TIMEOUT);

    // Nettoyage depuis ce thread : image, tampon, session (le pool est libéré avec `Work`).
    {
        let mut work = capture.work();
        if let Some(frame) = work.frame.take() {
            frame.destroy();
        }
        if let Some(buffer) = work.buffer.take() {
            buffer.destroy();
        }
        work.pool = None;
    }
    session.destroy();
    let _ = inner.conn.flush();

    match result {
        Ok(Ok(shot)) => Ok(to_icon(&shot, max_w, max_h)),
        Ok(Err(why)) => {
            tracing::debug!("miniature de la fenêtre {window} : {why}");
            Ok(None)
        }
        Err(_) => {
            tracing::debug!("miniature de la fenêtre {window} : délai dépassé");
            Ok(None)
        }
    }
}

/// `wl_shm` est déjà en alpha prémultiplié, comme `IconImage::rgba_premultiplied` : aucune conversion de l'alpha.
fn icon_image(width: u32, height: u32, rgba: Vec<u8>) -> IconImage {
    IconImage { width, height, rgba_premultiplied: rgba }
}

fn to_icon(shot: &Shot, max_w: u32, max_h: u32) -> Option<IconImage> {
    let (width, height, rgba) = downscale(shot, max_w, max_h)?;
    Some(icon_image(width, height, rgba))
}

/// RGBA prémultiplié d'un pixel `wl_shm` (ARGB/XRGB 8888 = octets B, G, R, A ; ABGR/XBGR 8888 = R, G, B, A ; les formats X
/// sont opaques). L'alpha de `wl_shm` est déjà prémultiplié.
fn pixel(format: wl_shm::Format, px: &[u8]) -> Option<[u8; 4]> {
    match format {
        wl_shm::Format::Argb8888 => Some([px[2], px[1], px[0], px[3]]),
        wl_shm::Format::Xrgb8888 => Some([px[2], px[1], px[0], 255]),
        wl_shm::Format::Abgr8888 => Some([px[0], px[1], px[2], px[3]]),
        wl_shm::Format::Xbgr8888 => Some([px[0], px[1], px[2], 255]),
        _ => None,
    }
}

/// Réduit l'image pour tenir dans `max_w` × `max_h` (jamais d'agrandissement, proportions gardées) par moyenne des pixels
/// recouverts, et la convertit en RGBA.
fn downscale(shot: &Shot, max_w: u32, max_h: u32) -> Option<(u32, u32, Vec<u8>)> {
    let (sw, sh) = (shot.width as usize, shot.height as usize);
    if sw == 0 || sh == 0 || max_w == 0 || max_h == 0 || shot.data.len() < sw * sh * 4 {
        return None;
    }
    let scale = (max_w as f32 / sw as f32).min(max_h as f32 / sh as f32).min(1.0);
    let (dw, dh) = (((sw as f32 * scale).round() as usize).max(1), ((sh as f32 * scale).round() as usize).max(1));
    let mut out = Vec::with_capacity(dw * dh * 4);
    for dy in 0..dh {
        let (y0, y1) = (dy * sh / dh, ((dy + 1) * sh / dh).max(dy * sh / dh + 1));
        for dx in 0..dw {
            let (x0, x1) = (dx * sw / dw, ((dx + 1) * sw / dw).max(dx * sw / dw + 1));
            let mut sum = [0u32; 4];
            for y in y0..y1.min(sh) {
                for x in x0..x1.min(sw) {
                    let i = (y * sw + x) * 4;
                    for (s, v) in sum.iter_mut().zip(pixel(shot.format, &shot.data[i..i + 4])?) {
                        *s += v as u32;
                    }
                }
            }
            let n = ((y1.min(sh) - y0) * (x1.min(sw) - x0)).max(1) as u32;
            out.extend(sum.map(|s| ((s + n / 2) / n) as u8));
        }
    }
    Some((dw as u32, dh as u32, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shot(format: wl_shm::Format, width: u32, height: u32, pixel: [u8; 4]) -> Shot {
        Shot { width, height, format, data: pixel.repeat((width * height) as usize) }
    }

    #[test]
    fn argb_bytes_are_bgra_and_xrgb_is_opaque() {
        let argb = downscale(&shot(wl_shm::Format::Argb8888, 2, 2, [10, 20, 30, 200]), 8, 8).unwrap();
        assert_eq!((argb.0, argb.1), (2, 2), "jamais d'agrandissement");
        assert_eq!(&argb.2[..4], &[30, 20, 10, 200], "octets B,G,R,A → R,G,B,A");
        let xrgb = downscale(&shot(wl_shm::Format::Xrgb8888, 1, 1, [10, 20, 30, 0]), 8, 8).unwrap();
        assert_eq!(xrgb.2, vec![30, 20, 10, 255], "l'octet X est ignoré, alpha opaque");
        let abgr = downscale(&shot(wl_shm::Format::Abgr8888, 1, 1, [1, 2, 3, 4]), 8, 8).unwrap();
        assert_eq!(abgr.2, vec![1, 2, 3, 4]);
    }

    #[test]
    fn the_image_is_reduced_to_fit_keeping_its_proportions() {
        let (w, h, rgba) = downscale(&shot(wl_shm::Format::Argb8888, 1920, 1080, [0, 0, 255, 255]), 192, 192).unwrap();
        assert_eq!((w, h), (192, 108));
        assert_eq!(rgba.len(), 192 * 108 * 4);
        assert_eq!(&rgba[..4], &[255, 0, 0, 255], "couleur unie conservée par la moyenne");
        let (w, h, _) = downscale(&shot(wl_shm::Format::Argb8888, 100, 400, [0; 4]), 200, 200).unwrap();
        assert_eq!((w, h), (50, 200));
    }

    #[test]
    fn a_reduction_averages_the_covered_pixels() {
        // 2×1 : un pixel noir, un blanc → 1×1 gris moyen.
        let data = vec![0, 0, 0, 255, 255, 255, 255, 255];
        let (w, h, rgba) = downscale(&Shot { width: 2, height: 1, format: wl_shm::Format::Argb8888, data }, 1, 1).unwrap();
        assert_eq!((w, h, rgba), (1, 1, vec![128, 128, 128, 255]));
    }

    #[test]
    fn unsupported_or_truncated_images_give_nothing() {
        assert!(downscale(&shot(wl_shm::Format::Rgb565, 2, 2, [0; 4]), 8, 8).is_none());
        assert!(downscale(&Shot { width: 4, height: 4, format: wl_shm::Format::Argb8888, data: vec![0; 8] }, 8, 8).is_none());
        assert!(downscale(&shot(wl_shm::Format::Argb8888, 2, 2, [0; 4]), 0, 8).is_none());
    }

    #[test]
    fn the_preferred_format_has_the_lowest_rank() {
        assert_eq!(format_rank(wl_shm::Format::Argb8888), Some(0));
        assert!(format_rank(wl_shm::Format::Xrgb8888) < format_rank(wl_shm::Format::Abgr8888));
        assert_eq!(format_rank(wl_shm::Format::Rgb565), None);
    }

    #[test]
    fn windows_are_paired_by_app_id_and_title_then_by_rank() {
        let wlr = [(1, "foot", "a"), (2, "foot", "a"), (3, "firefox", "Accueil")];
        let ext = [(10, "foot", "a"), (11, "foot", "a"), (12, "firefox", "Accueil")];
        assert_eq!(match_ext(&wlr, &ext, 3), Some(12));
        assert_eq!(match_ext(&wlr, &ext, 1), Some(10), "1re fenêtre semblable ↔ 1re de l'autre liste");
        assert_eq!(match_ext(&wlr, &ext, 2), Some(11));
        assert_eq!(match_ext(&wlr, &ext, 99), None);
    }

    #[test]
    fn a_title_that_changed_falls_back_on_a_unique_app_id() {
        let wlr = [(1, "firefox", "Ancien titre")];
        assert_eq!(match_ext(&wlr, &[(7, "firefox", "Nouveau titre")], 1), Some(7));
        // Deux candidats : ambigu, on ne devine pas.
        assert_eq!(match_ext(&wlr, &[(7, "firefox", "x"), (8, "firefox", "y")], 1), None);
        assert_eq!(match_ext(&wlr, &[(7, "foot", "x")], 1), None);
    }
}
