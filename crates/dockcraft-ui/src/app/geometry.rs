//! Géométrie de la fenêtre : placement, struts, région cliquable et masquage intelligent.

use std::time::{Duration, Instant};

use dockcraft_core::{DockPosition, PxRect};
use egui::Rect;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde_json::json;

use crate::render::Frame;

use super::{
    DockApp,
    metrics::{dock_strut, ordered_monitors, select_monitor, window_rect},
};

impl DockApp {
    /// Récupère l'identifiant natif de la fenêtre créée par winit (XID sous X11, HWND sous Windows), une seule fois.
    pub(super) fn bind_native_window(&mut self, frame: &eframe::Frame) {
        if self.native.is_some() {
            return;
        }
        let id = frame.window_handle().ok().and_then(|h| match h.as_raw() {
            RawWindowHandle::Xcb(h) => Some(u64::from(h.window.get())),
            // `window` est un `c_ulong` : 64 bits sous Linux, 32 bits sous Windows (cible vérifiée en compilation croisée).
            #[allow(clippy::useless_conversion)]
            RawWindowHandle::Xlib(h) => Some(u64::from(h.window)),
            // Le backend Windows reconstruit le HWND par `id as usize` (cf. `win32::hwnd_of`).
            RawWindowHandle::Win32(h) => Some(h.hwnd.get() as usize as u64),
            _ => None,
        });
        if let Some(id) = id {
            self.bind_native(id, true);
        }
    }

    /// Mémorise l'identifiant natif de la fenêtre du Dock. `configure` : appelle `setup_dock_window` (type DOCK, STICKY,
    /// ABOVE, tous les bureaux — redondant avec `with_window_type`, mais indispensable pour l'état « sticky/above » d'une
    /// fenêtre déjà mappée). L'hôte layer-shell le fait déjà au placement initial (`place_hosted`) : `configure = false`.
    pub(super) fn bind_native(&mut self, id: u64, configure: bool) {
        if self.native.is_some() {
            return;
        }
        if configure && let Err(e) = self.backend.setup_dock_window(id, self.cfg.dock.position) {
            tracing::warn!("configuration EWMH du Dock: {e}");
        }
        self.native = Some(id);
    }

    /// Place la fenêtre sur le moniteur choisi et réécrit les struts.
    ///
    /// Déclenché par `need_place` : au démarrage, changement d'écran (RandR), d'échelle, ou de réglage
    /// (taille d'icône, position, moniteur, **mode de masquage**…). Les struts sont réservés seulement en
    /// `AlwaysVisible` ; `StrutReservation::for_edge` remet à zéro les autres bords, donc un changement de
    /// position ne laisse jamais d'ancienne réservation derrière lui.
    pub(super) fn apply_geometry(&mut self, ctx: &egui::Context, ppp: f32) {
        let Some(win) = self.native else { return };
        let screen = match self.backend.screen_info() {
            Ok(s) => s,
            Err(e) => return tracing::warn!("écrans: {e}"),
        };
        let mon = select_monitor(&screen, self.cfg.dock.monitor_index).rect;
        self.monitor = mon;
        let pos = self.cfg.dock.position;
        let rect = window_rect(pos, &self.metrics, mon, ppp);
        if let Err(e) = self.backend.place_window(win, rect) {
            tracing::warn!("placement: {e}");
        }
        self.wanted_rect = Some(rect);
        self.reasserts = 0;
        if self.can_position {
            // Le WM peut déplacer ou redimensionner la fenêtre : on mesure ensuite (cf. `poll_geometry`).
            self.geom_polls = 40;
        } else {
            // Layer-shell (Wayland) : le compositeur place la surface d'après l'ancre et la marge demandées, il n'y a ni
            // décalage à mesurer ni demande à renouveler. La géométrie « mesurée » est celle qu'on a demandée.
            self.geom_polls = 0;
            self.win_geom = Some(rect);
        }
        let strut = dock_strut(&self.cfg, &self.metrics, mon, screen.size, ppp);
        if let Err(e) = self.backend.reserve_space(win, strut) {
            tracing::warn!("struts: {e}");
        }
        self.placed_ppp = ppp;
        self.need_place = false;
        self.last_region = None;
        self.screen = Some(screen);
        if !self.can_position {
            self.log_display(ppp); // pas de boucle de mesure : le résumé d'affichage est publié tout de suite
        }
        self.refresh_prefs_env(ctx);
    }

    /// Sans effet quand `Capabilities::positioning` est `false` (`geom_polls` reste à 0 : voir `apply_geometry`).
    ///
    /// Mesure la fenêtre réellement obtenue pendant ~4 s après chaque placement (le gestionnaire de
    /// fenêtres répond de façon asynchrone, et Muffin peut décaler ou rogner un dock). Si la demande
    /// n'est pas respectée, elle est renouvelée ; le dessin se centre ensuite sur la position mesurée.
    pub(super) fn poll_geometry(&mut self, ctx: &egui::Context) {
        let Some(win) = self.native else { return };
        if self.geom_polls == 0 {
            return;
        }
        if self.last_geom_poll.elapsed() < Duration::from_millis(100) {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        self.last_geom_poll = Instant::now();
        self.geom_polls -= 1;
        match self.backend.window_geometry(win) {
            Ok(g) => {
                if self.win_geom != Some(g) {
                    self.win_geom = Some(g);
                    ctx.request_repaint();
                }
                if let Some(want) = self.wanted_rect.filter(|w| *w != g)
                    && self.reasserts < 3
                    && self.geom_polls.is_multiple_of(8)
                {
                    self.reasserts += 1;
                    tracing::debug!("fenêtre du Dock: demandé {want:?}, obtenu {g:?} — nouvelle demande");
                    let _ = self.backend.place_window(win, want);
                }
            }
            Err(e) => tracing::warn!("géométrie de la fenêtre: {e}"),
        }
        if self.geom_polls == 0 {
            self.log_display(ctx.pixels_per_point());
        } else {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Résumé unique de l'affichage (log `info` + sortie de `dockcraft --state`).
    fn log_display(&self, ppp: f32) {
        let info = json!({
            "backend": self.backend.name(),
            "ppp": ppp,
            "monitors": self.screen.as_ref().map(|s| ordered_monitors(s).iter().enumerate().map(|(i, m)| json!({"index": i, "name": m.name, "x": m.rect.x, "y": m.rect.y, "w": m.rect.w, "h": m.rect.h, "primary": m.primary})).collect::<Vec<_>>()),
            "virtual_screen": self.screen.as_ref().map(|s| json!([s.size.0, s.size.1])),
            "chosen_monitor": [self.monitor.x, self.monitor.y, self.monitor.w, self.monitor.h],
            "window_wanted": self.wanted_rect.map(|r| [r.x, r.y, r.w as i32, r.h as i32]),
            "window_actual": self.win_geom.map(|r| [r.x, r.y, r.w as i32, r.h as i32]),
            "egui_content_pt": [self.content.x, self.content.y],
        });
        tracing::info!("affichage: {info}");
        if let Ok(mut d) = self.diag.lock() {
            *d = info;
        }
    }

    /// Centre de la bande sur l'axe principal, en points, dans le repère de la fenêtre :
    /// le centre du **moniteur** vu depuis la position **réelle** de la fenêtre.
    pub(super) fn strip_center(&self, ppp: f32, fr: &Frame) -> f32 {
        let Some(g) = self.win_geom else { return fr.main_len() / 2.0 };
        let (monitor_center, window_origin) =
            if self.cfg.dock.position.is_horizontal() { (self.monitor.x as f32 + self.monitor.w as f32 / 2.0, g.x as f32) } else { (self.monitor.y as f32 + self.monitor.h as f32 / 2.0, g.y as f32) };
        (monitor_center - window_origin) / ppp
    }

    // ── événements ──────────────────────────────────────────────────────────

    /// La fenêtre active chevauche-t-elle la bande du Dock (px absolus) ?
    pub(super) fn active_overlaps_dock(&self, ppp: f32) -> bool {
        let (Some(a), Some(g)) = (self.active_rect, self.win_geom) else { return false };
        let m = &self.metrics;
        let t = ((m.margin + m.shelf) * ppp).ceil() as i32;
        let (s0, s1) = ((self.strip_extent.0 * ppp) as i32, (self.strip_extent.1 * ppp) as i32);
        let len = (s1 - s0).max(0) as u32;
        let band = match self.cfg.dock.position {
            DockPosition::Top => PxRect::new(g.x + s0, g.y, len, t as u32),
            DockPosition::Bottom => PxRect::new(g.x + s0, g.y + g.h as i32 - t, len, t as u32),
            DockPosition::Left => PxRect::new(g.x, g.y + s0, t as u32, len),
            DockPosition::Right => PxRect::new(g.x + g.w as i32 - t, g.y + s0, t as u32, len),
        };

        a.intersects(&band)
    }

    pub(super) fn update_input_region(&mut self, region: Rect, ppp: f32) {
        let Some(win) = self.native else { return };
        let px = PxRect::new((region.min.x * ppp).floor() as i32, (region.min.y * ppp).floor() as i32, (region.width() * ppp).ceil() as u32, (region.height() * ppp).ceil() as u32);
        let rects = vec![px];
        if self.last_region.as_ref() != Some(&rects) {
            if let Err(e) = self.backend.set_input_region(win, Some(&rects)) {
                tracing::warn!("région d'entrée: {e}");
            }
            self.last_region = Some(rects);
        }
    }
}
