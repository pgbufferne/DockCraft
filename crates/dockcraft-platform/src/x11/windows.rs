//! Lecture des fenêtres de premier niveau : `_NET_CLIENT_LIST`, `_NET_ACTIVE_WINDOW`, propriétés ICCCM/EWMH.

use dockcraft_core::{WindowId, WindowInfo};
use x11rb::{
    connection::Connection,
    cookie::Cookie,
    errors::ReplyError,
    protocol::xproto::{AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, EventMask, GetPropertyReply, StackMode, Window},
    rust_connection::RustConnection,
};

use super::Inner;
use crate::{
    backend::{BackendError, DesktopSnapshot, IconImage, Result},
    desktop_entry::WindowHints,
};

type PropCookie<'c> = Cookie<'c, RustConnection, GetPropertyReply>;

/// `None` si la fenêtre a disparu entre-temps (BadWindow) : situation normale, pas une erreur.
fn reply(c: PropCookie<'_>) -> Result<Option<GetPropertyReply>> {
    match c.reply() {
        Ok(r) => Ok(Some(r)),
        Err(ReplyError::X11Error(_)) => Ok(None),
        Err(e) => Err(BackendError::from(e)),
    }
}

fn words(r: &GetPropertyReply) -> Vec<u32> {
    r.value32().map(Iterator::collect).unwrap_or_default()
}

fn text(r: &GetPropertyReply) -> Option<String> {
    (r.value_len > 0).then(|| String::from_utf8_lossy(&r.value).trim_end_matches('\0').to_owned()).filter(|s| !s.is_empty())
}

impl Inner {
    fn get(&self, w: Window, prop: impl Into<u32>, ty: impl Into<u32>, len: u32) -> Result<PropCookie<'_>> {
        Ok(self.conn.get_property(false, w, prop, ty, 0, len)?)
    }

    pub(super) fn client_list(&self) -> Result<Vec<Window>> {
        let c = self.get(self.root, self.atoms._NET_CLIENT_LIST, AtomEnum::WINDOW, 4096)?;
        Ok(reply(c)?.map(|r| words(&r)).unwrap_or_default())
    }

    pub(super) fn active_window(&self) -> Result<Option<Window>> {
        let c = self.get(self.root, self.atoms._NET_ACTIVE_WINDOW, AtomEnum::WINDOW, 1)?;
        Ok(reply(c)?.and_then(|r| words(&r).first().copied()).filter(|w| *w != 0))
    }

    fn atom(&self, name: &str) -> Result<u32> {
        Ok(self.conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
    }

    /// `_NET_CLIENT_LIST_STACKING` (bas → haut), avec le même filtre que `snapshot`, sans les fenêtres minimisées.
    pub(super) fn stacking_order(&self) -> Result<Vec<WindowId>> {
        let c = self.get(self.root, self.atom("_NET_CLIENT_LIST_STACKING")?, AtomEnum::WINDOW, 4096)?;
        let stack = reply(c)?.map(|r| words(&r)).unwrap_or_default();
        let mut order = Vec::with_capacity(stack.len());
        for w in stack {
            if let Some(info) = self.read_window(w)?
                && !info.minimized
            {
                order.push(info.id);
            }
        }
        Ok(order)
    }

    /// Remonte chaque fenêtre, de la plus basse à la plus haute. `_NET_RESTACK_WINDOW` (source « pager ») est
    /// préféré : Muffin / Mutter ignorent un `ConfigureWindow` visant une application inactive et la marquent
    /// « demande l'attention ». `ConfigureWindow` sert de repli pour les gestionnaires sans ce message.
    pub(super) fn restore_stacking(&self, order: &[WindowId]) -> Result<()> {
        let restack = self.atom("_NET_RESTACK_WINDOW")?;
        let c = self.get(self.root, self.atom("_NET_SUPPORTED")?, AtomEnum::ATOM, 1024)?;
        let ewmh = reply(c)?.is_some_and(|r| words(&r).contains(&restack));
        for id in order {
            let w = id.0 as u32;
            // Une fenêtre disparue entre-temps n'est pas une erreur.
            if ewmh {
                let event = ClientMessageEvent::new(32, w, restack, [2, 0, u32::from(StackMode::ABOVE), 0, 0]);
                self.conn.send_event(false, self.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, event)?.ignore_error();
            } else {
                self.conn.configure_window(w, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))?.ignore_error();
            }
        }
        self.conn.flush()?;
        Ok(())
    }

    /// Toutes les requêtes d'une fenêtre partent *avant* la première lecture de réponse (pipelining).
    /// Renvoie `None` pour les fenêtres à ignorer (docks, bureau, hors barre des tâches…).
    pub(super) fn read_window(&self, w: Window) -> Result<Option<WindowInfo>> {
        let a = &self.atoms;
        let c_type = self.get(w, a._NET_WM_WINDOW_TYPE, AtomEnum::ATOM, 16)?;
        let c_state = self.get(w, a._NET_WM_STATE, AtomEnum::ATOM, 32)?;
        let c_name = self.get(w, a._NET_WM_NAME, a.UTF8_STRING, 256)?;
        let c_name_legacy = self.get(w, AtomEnum::WM_NAME, AtomEnum::ANY, 256)?;
        let c_class = self.get(w, AtomEnum::WM_CLASS, AtomEnum::STRING, 256)?;
        let c_gtk = self.get(w, a._GTK_APPLICATION_ID, a.UTF8_STRING, 64)?;
        let c_pid = self.get(w, a._NET_WM_PID, AtomEnum::CARDINAL, 1)?;
        let c_desktop = self.get(w, a._NET_WM_DESKTOP, AtomEnum::CARDINAL, 1)?;
        let c_hints = self.get(w, AtomEnum::WM_HINTS, AtomEnum::WM_HINTS, 9)?;

        let (Some(r_type), Some(r_state), Some(r_name), Some(r_legacy), Some(r_class), Some(r_gtk), Some(r_pid), Some(r_desktop), Some(r_hints)) =
            (reply(c_type)?, reply(c_state)?, reply(c_name)?, reply(c_name_legacy)?, reply(c_class)?, reply(c_gtk)?, reply(c_pid)?, reply(c_desktop)?, reply(c_hints)?)
        else {
            return Ok(None); // la fenêtre a disparu
        };

        // Seules les fenêtres « normales » ou les dialogues (ou sans type) ont leur place dans un Dock.
        let types = words(&r_type);
        if !types.is_empty() && !types.iter().any(|t| *t == a._NET_WM_WINDOW_TYPE_NORMAL || *t == a._NET_WM_WINDOW_TYPE_DIALOG) {
            return Ok(None);
        }
        let states = words(&r_state);
        if states.contains(&a._NET_WM_STATE_SKIP_TASKBAR) {
            return Ok(None);
        }

        // WM_CLASS = « instance\0classe\0 ».
        let class_text = String::from_utf8_lossy(&r_class.value).into_owned();
        let mut parts = class_text.split('\0').filter(|s| !s.is_empty());
        let (wm_instance, wm_class) = (parts.next().map(String::from), parts.next().map(String::from));
        let gtk_app_id = text(&r_gtk);
        let pid = words(&r_pid).first().copied();
        // Les fenêtres de DockCraft lui-même (lanceur, menus, piles) sont ignorées,
        // sauf la fenêtre des préférences (`dockcraft-prefs`) pour qu'on puisse la retrouver.
        if pid == Some(std::process::id()) {
            let is_prefs = wm_instance.as_deref() == Some("dockcraft-prefs")
                || wm_class.as_deref() == Some("dockcraft-prefs")
                || text(&r_name).as_deref().is_some_and(|t| t.contains("Réglages du Dock") || t.contains("Dock Settings"));
            if !is_prefs {
                return Ok(None);
            }
        }

        // WM_HINTS : `flags` est le 1er mot ; UrgencyHint = 1 << 8.
        let urgent_hint = words(&r_hints).first().is_some_and(|f| f & (1 << 8) != 0);

        let hints = WindowHints { wm_class: wm_class.as_deref(), wm_instance: wm_instance.as_deref(), gtk_application_id: gtk_app_id.as_deref(), pid };
        let app_id = self.index.resolve(&hints).map(|e| e.id.clone());

        Ok(Some(WindowInfo {
            id: WindowId(u64::from(w)),
            title: text(&r_name).or_else(|| text(&r_legacy)).unwrap_or_default(),
            wm_instance,
            wm_class,
            gtk_app_id,
            pid,
            app_id,
            desktop: words(&r_desktop).first().copied(),
            minimized: states.contains(&a._NET_WM_STATE_HIDDEN),
            demands_attention: urgent_hint || states.contains(&a._NET_WM_STATE_DEMANDS_ATTENTION),
        }))
    }

    pub(super) fn snapshot(&self) -> Result<DesktopSnapshot> {
        let mut windows = Vec::new();
        for w in self.client_list()? {
            if let Some(info) = self.read_window(w)? {
                windows.push(info);
            }
        }
        let active = self.active_window()?;
        let active_geometry = active.filter(|a| windows.iter().any(|w| w.id.0 == u64::from(*a) && !w.minimized)).and_then(|a| self.window_geometry(a).ok());

        let visible_apps: std::collections::HashSet<&str> = windows.iter().filter_map(|w| w.app_id.as_deref()).collect();
        let background_apps: Vec<String> = self.tray_apps().into_iter().filter(|id| !visible_apps.contains(id.as_str())).collect();

        Ok(DesktopSnapshot { windows, active: active.map(|w| WindowId(u64::from(w))), active_geometry, background_apps })
    }
    /// Détecte universellement (Cinnamon, XFCE, KDE, i3…) les applications GUI ayant
    /// une fenêtre cachée/minimisée dans le serveur X11 mais absente de `_NET_CLIENT_LIST`.
    /// Détecte universellement (Cinnamon, XFCE, KDE, i3…) les applications GUI ayant
    /// une fenêtre cachée/minimisée dans le serveur X11 mais absente de `_NET_CLIENT_LIST`.
    pub(super) fn tray_apps(&self) -> Vec<String> {
        let mut out = Vec::new();
        let my_pid = std::process::id();

        let Some(root_tree) = self.conn.query_tree(self.root).ok().and_then(|c| c.reply().ok()) else {
            return out;
        };

        // Beaucoup de WM reparentent les fenêtres clientes à 1 niveau sous `root`.
        let mut candidates = root_tree.children;
        for &w in &candidates.clone() {
            if let Some(sub) = self.conn.query_tree(w).ok().and_then(|c| c.reply().ok()) {
                candidates.extend(sub.children);
            }
        }

        for w in candidates {
            let Ok(c_pid) = self.get(w, self.atoms._NET_WM_PID, AtomEnum::CARDINAL, 1) else { continue };
            let Ok(c_class) = self.get(w, AtomEnum::WM_CLASS, AtomEnum::STRING, 256) else { continue };
            let Ok(c_gtk) = self.get(w, self.atoms._GTK_APPLICATION_ID, self.atoms.UTF8_STRING, 64) else { continue };

            let pid = reply(c_pid).ok().flatten().and_then(|r| words(&r).first().copied());
            if pid == Some(my_pid) {
                continue;
            }
            let class_raw = reply(c_class).ok().flatten().map(|r| String::from_utf8_lossy(&r.value).into_owned()).unwrap_or_default();
            let mut parts = class_raw.split('\0').filter(|s| !s.is_empty());
            let (wm_instance, wm_class) = (parts.next(), parts.next());
            let gtk_app_id = reply(c_gtk).ok().flatten().and_then(|r| text(&r));

            // Une fenêtre X11 sans WM_CLASS ni _GTK_APPLICATION_ID n'est pas une fenêtre d'application.
            if wm_class.is_none() && wm_instance.is_none() && gtk_app_id.is_none() {
                continue;
            }

            let hints = WindowHints { wm_class, wm_instance, gtk_application_id: gtk_app_id.as_deref(), pid };
            if let Some(entry) = self.index.resolve(&hints)
                && !entry.no_display
                && !out.contains(&entry.id)
            {
                out.push(entry.id.clone());
            }
        }

        out
    }

    /// `_NET_WM_ICON` : suite de blocs `[largeur, hauteur, largeur×hauteur pixels ARGB]`.
    /// Choisit la plus petite icône ≥ `min_size`, sinon la plus grande disponible.
    pub(super) fn window_icon(&self, w: Window, min_size: u32) -> Result<Option<IconImage>> {
        let c = self.get(w, self.atoms._NET_WM_ICON, AtomEnum::CARDINAL, 1 << 18)?;
        let Some(data) = reply(c)?.map(|r| words(&r)) else { return Ok(None) };

        let mut best: Option<(u32, u32, &[u32])> = None;
        let mut rest = data.as_slice();
        while let [width, height, tail @ ..] = rest {
            let n = (*width as usize).saturating_mul(*height as usize);
            if *width == 0 || *height == 0 || n > tail.len() {
                break;
            }
            let (pixels, next) = tail.split_at(n);
            let better = match best {
                None => true,
                Some((bw, _, _)) => (*width >= min_size && (bw < min_size || *width < bw)) || (bw < min_size && *width > bw),
            };
            if better {
                best = Some((*width, *height, pixels));
            }
            rest = next;
        }
        Ok(best.map(|(w, h, px)| IconImage::from_argb32(w, h, px)))
    }
}
