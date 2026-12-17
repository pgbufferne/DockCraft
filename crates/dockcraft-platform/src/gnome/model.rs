//! Décodage des données du pont GNOME (`docs/GNOME-BRIDGE.md`, §4 à §6). Aucun accès à D-Bus ici.

use dockcraft_core::{PxRect, WindowId, WindowInfo};
use serde::Deserialize;

use crate::backend::{BackendEvent, DesktopSnapshot};

/// Une entrée de `ListWindows()`. Les clés inutilisées (`app_name`, `wayland`, `monitor`) sont ignorées.
#[derive(Debug, Deserialize)]
struct BridgeWindow {
    id: u64,
    title: String,
    app_id: Option<String>,
    wm_class: Option<String>,
    wm_instance: Option<String>,
    gtk_app_id: Option<String>,
    pid: i64,
    minimized: bool,
    focused: bool,
    attention: bool,
    workspace: i32,
    frame: [i32; 4],
    scale: f64,
}

#[derive(Debug, Deserialize)]
struct ActiveGeometryPayload {
    frame: [i32; 4],
    scale: f64,
}

impl BridgeWindow {
    fn into_window_info(self) -> WindowInfo {
        // `null` et `""` donnent `None` : un `Some("")` regrouperait à tort des fenêtres sans rapport.
        let non_empty = |v: Option<String>| v.filter(|s| !s.is_empty());
        WindowInfo {
            id: WindowId(self.id),
            title: self.title,
            wm_instance: non_empty(self.wm_instance),
            wm_class: non_empty(self.wm_class),
            gtk_app_id: non_empty(self.gtk_app_id),
            pid: u32::try_from(self.pid).ok().filter(|&p| p != 0),
            app_id: non_empty(self.app_id),
            // Convention EWMH, comme X11 : tous les bureaux (-1) donne 0xFFFF_FFFF.
            desktop: Some(u32::try_from(self.workspace).unwrap_or(u32::MAX)),
            minimized: self.minimized,
            demands_attention: self.attention,
        }
    }
}

/// Pixels logiques vers pixels physiques. On met à l'échelle les bords, pas la largeur et la hauteur.
/// Exact seulement si tous les moniteurs ont la même échelle.
fn frame_to_px([x, y, w, h]: [i32; 4], scale: f64) -> PxRect {
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let px = |v: i32| (f64::from(v) * scale).round() as i32;
    let (left, top) = (px(x), px(y));
    let (right, bottom) = (px(x.saturating_add(w)), px(y.saturating_add(h)));
    PxRect::new(left, top, (right - left).max(0) as u32, (bottom - top).max(0) as u32)
}

/// Même règle que le backend X11 : on masque nos propres fenêtres, sauf celle des préférences.
fn is_own_window_to_hide(w: &WindowInfo, own_pid: u32) -> bool {
    w.pid == Some(own_pid)
        && !(w.wm_instance.as_deref() == Some("dockcraft-prefs")
            || w.wm_class.as_deref() == Some("dockcraft-prefs")
            || w.title.contains("Réglages du Dock")
            || w.title.contains("Dock Settings"))
}

/// Construit l'instantané à partir du JSON de `ListWindows()`. `resolve` complète un `app_id` absent.
pub(super) fn snapshot_from_json(
    json: &str,
    own_pid: u32,
    resolve: impl Fn(&WindowInfo) -> Option<String>,
) -> serde_json::Result<DesktopSnapshot> {
    let entries: Vec<BridgeWindow> = serde_json::from_str(json)?;
    let mut snapshot = DesktopSnapshot::default();
    for entry in entries {
        let focused = entry.focused;
        let geometry = (!entry.minimized).then(|| frame_to_px(entry.frame, entry.scale));
        let mut window = entry.into_window_info();
        if is_own_window_to_hide(&window, own_pid) {
            continue;
        }
        if window.app_id.is_none() {
            window.app_id = resolve(&window);
        }
        if focused {
            snapshot.active = Some(window.id);
            snapshot.active_geometry = geometry;
        }
        snapshot.windows.push(window);
    }
    Ok(snapshot)
}

/// Charge utile de `ActiveGeometryChanged` (API 2) : un objet, ou la chaîne `"null"`.
pub(super) fn geometry_from_json(json: &str) -> serde_json::Result<Option<PxRect>> {
    let payload: Option<ActiveGeometryPayload> = serde_json::from_str(json)?;
    Ok(payload.map(|p| frame_to_px(p.frame, p.scale)))
}

/// Ce que l'UI sait déjà : sert à n'émettre un événement que s'il change quelque chose.
#[derive(Default)]
pub(super) struct SentState(Option<DesktopSnapshot>);

impl SentState {
    pub(super) fn snapshot(&mut self, next: DesktopSnapshot) -> Option<BackendEvent> {
        if self.0.as_ref() == Some(&next) {
            return None;
        }
        self.0 = Some(next.clone());
        Some(BackendEvent::Snapshot(next))
    }

    pub(super) fn geometry(&mut self, next: Option<PxRect>) -> Option<BackendEvent> {
        if let Some(sent) = self.0.as_mut() {
            if sent.active_geometry == next {
                return None;
            }
            sent.active_geometry = next;
        }
        Some(BackendEvent::ActiveGeometry(next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: u64, pid: i64, extra: &str) -> String {
        format!(
            r#"{{"id":{id},"title":"T","app_id":null,"app_name":null,"wm_class":"","wm_instance":null,"gtk_app_id":null,
                "pid":{pid},"minimized":false,"focused":false,"attention":true,"workspace":-1,
                "frame":[0,32,960,524],"wayland":true,"monitor":0,"scale":2{extra}}}"#
        )
    }

    #[test]
    fn documented_example_is_decoded() {
        let json = r#"[{"id":4210,"title":"DockCraft — Mozilla Firefox","app_id":"firefox.desktop","app_name":"Firefox",
            "wm_class":"firefox","wm_instance":"Navigator","gtk_app_id":null,"pid":3121,"minimized":false,"focused":true,
            "attention":false,"workspace":0,"frame":[0,32,1920,1048],"wayland":true,"monitor":0,"scale":1}]"#;
        let s = snapshot_from_json(json, 1, |_| panic!("app_id déjà fourni")).unwrap();
        assert_eq!(s.active, Some(WindowId(4210)));
        assert_eq!(s.active_geometry, Some(PxRect::new(0, 32, 1920, 1048)));
        assert_eq!(s.windows[0].app_id.as_deref(), Some("firefox.desktop"));
        assert_eq!((s.windows[0].pid, s.windows[0].desktop), (Some(3121), Some(0)));
    }

    #[test]
    fn nulls_sentinels_and_resolution() {
        let s = snapshot_from_json(&format!("[{}]", window(7, 0, "")), 1, |_| Some("x.desktop".into())).unwrap();
        let w = &s.windows[0];
        assert_eq!((w.pid, w.wm_class.clone(), w.desktop), (None, None, Some(u32::MAX)));
        assert_eq!(w.app_id.as_deref(), Some("x.desktop"));
        assert!(w.demands_attention);
        assert_eq!((s.active, s.active_geometry), (None, None));
    }

    #[test]
    fn own_windows_are_hidden_except_preferences() {
        let prefs = window(2, 42, "").replace(r#""title":"T""#, r#""title":"Réglages du Dock""#);
        let json = format!("[{},{prefs},{}]", window(1, 42, ""), window(3, 43, ""));
        let s = snapshot_from_json(&json, 42, |_| None).unwrap();
        assert_eq!(s.windows.iter().map(|w| w.id.0).collect::<Vec<_>>(), [2, 3]);
    }

    #[test]
    fn invalid_list_is_an_error() {
        assert!(snapshot_from_json("{}", 1, |_| None).is_err());
        assert!(snapshot_from_json(r#"[{"id":1}]"#, 1, |_| None).is_err());
    }

    #[test]
    fn geometry_payloads() {
        assert_eq!(geometry_from_json("null").unwrap(), None);
        let g = geometry_from_json(r#"{"frame":[10,10,101,101],"scale":1.25}"#).unwrap();
        assert_eq!(g, Some(PxRect::new(13, 13, 126, 126)));
        assert!(geometry_from_json("[0,0,10,10]").is_err(), "format de l'API 1 refusé");
    }

    #[test]
    fn unchanged_state_is_not_resent() {
        let mut sent = SentState::default();
        assert!(sent.snapshot(DesktopSnapshot::default()).is_some());
        assert!(sent.snapshot(DesktopSnapshot::default()).is_none());
        let rect = Some(PxRect::new(0, 0, 10, 10));
        assert!(sent.geometry(rect).is_some());
        assert!(sent.geometry(rect).is_none());
        assert!(sent.snapshot(DesktopSnapshot::default()).is_some(), "la géométrie a changé entre-temps");
    }
}
