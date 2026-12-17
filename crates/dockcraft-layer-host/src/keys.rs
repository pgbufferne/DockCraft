//! Traduction clavier : keymap xkb du compositeur + codes evdev bruts → événements egui (touche + texte).
//! Le backend relaie les événements `wl_keyboard` tels quels (sctk n'a pas `xkbcommon` dans nos pins) ; la
//! répétition des touches est générée par l'hôte (Wayland ne la fait pas côté serveur).

use xkbcommon::xkb::{self, Keycode, Keysym};

pub struct Xkb {
    ctx: xkb::Context,
    keymap: Option<xkb::Keymap>,
    state: Option<xkb::State>,
    generation: u64,
}

impl Default for Xkb {
    fn default() -> Self {
        Self { ctx: xkb::Context::new(xkb::CONTEXT_NO_FLAGS), keymap: None, state: None, generation: 0 }
    }
}

/// Code evdev → keycode xkb (décalage historique de 8).
fn kc(evdev: u32) -> Keycode {
    Keycode::new(evdev + 8)
}

impl Xkb {
    pub fn new() -> Self {
        Self::default()
    }

    /// Un keymap est chargé (sinon les masques bruts ne sont pas interprétables).
    pub fn has_state(&self) -> bool {
        self.state.is_some()
    }

    /// Compile le keymap s'il a changé (`generation`) ; ignoré sinon. Le texte est NUL-terminé par le compositeur.
    pub fn set_keymap(&mut self, generation: u64, text: &[u8]) {
        if generation == self.generation && self.state.is_some() {
            return;
        }
        let text = text.strip_suffix(&[0]).unwrap_or(text);
        let Ok(text) = String::from_utf8(text.to_vec()) else { return };
        match xkb::Keymap::new_from_string(&self.ctx, text, xkb::KEYMAP_FORMAT_TEXT_V1, xkb::KEYMAP_COMPILE_NO_FLAGS) {
            Some(km) => {
                self.state = Some(xkb::State::new(&km));
                self.keymap = Some(km);
                self.generation = generation;
            }
            None => tracing::warn!("keymap xkb illisible : clavier ignoré"),
        }
    }

    pub fn update_mask(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        if let Some(s) = &mut self.state {
            s.update_mask(depressed, latched, locked, 0, 0, group);
        }
    }

    /// Modificateurs egui d'après l'état xkb (Linux : `command` = Ctrl, pas de `mac_cmd`).
    pub fn modifiers(&self) -> egui::Modifiers {
        let Some(s) = &self.state else { return egui::Modifiers::NONE };
        let on = |name: &str| s.mod_name_is_active(name, xkb::STATE_MODS_EFFECTIVE);
        let ctrl = on(xkb::MOD_NAME_CTRL);
        egui::Modifiers { alt: on(xkb::MOD_NAME_ALT), ctrl, shift: on(xkb::MOD_NAME_SHIFT), mac_cmd: false, command: ctrl }
    }

    /// La touche se répète-t-elle quand on la maintient ? (Maj, Ctrl… non.)
    pub fn repeats(&self, evdev: u32) -> bool {
        self.keymap.as_ref().is_some_and(|k| k.key_repeats(kc(evdev)))
    }

    /// Événements egui d'un appui/relâchement : `Event::Key` (+ `Event::Text` à l'appui d'un caractère imprimable,
    /// sauf sous Ctrl/Alt où egui attend des raccourcis et non du texte). `repeat` : répétition automatique.
    /// Les modificateurs sont ceux de l'état xkb courant.
    pub fn key_events(&self, evdev: u32, pressed: bool, repeat: bool) -> Vec<egui::Event> {
        let Some(s) = &self.state else { return Vec::new() };
        let mods = self.modifiers();
        let code = kc(evdev);
        let mut out = Vec::new();
        if let Some(key) = egui_key(s.key_get_one_sym(code)) {
            out.push(egui::Event::Key { key, physical_key: None, pressed, repeat, modifiers: mods });
        }
        if pressed && !mods.ctrl && !mods.alt {
            let text = s.key_get_utf8(code);
            if !text.is_empty() && !text.chars().any(char::is_control) {
                out.push(egui::Event::Text(text));
            }
        }
        out
    }
}

/// Keysym → touche egui (touches nommées, lettres, chiffres). Les autres caractères passent par `Event::Text`.
fn egui_key(sym: Keysym) -> Option<egui::Key> {
    use egui::Key as K;
    use xkb::keysyms as ks;
    Some(match sym.raw() {
        ks::KEY_Escape => K::Escape,
        ks::KEY_Return | ks::KEY_KP_Enter => K::Enter,
        ks::KEY_Tab | ks::KEY_ISO_Left_Tab => K::Tab,
        ks::KEY_BackSpace => K::Backspace,
        ks::KEY_Delete | ks::KEY_KP_Delete => K::Delete,
        ks::KEY_Insert => K::Insert,
        ks::KEY_Home => K::Home,
        ks::KEY_End => K::End,
        ks::KEY_Page_Up => K::PageUp,
        ks::KEY_Page_Down => K::PageDown,
        ks::KEY_Left => K::ArrowLeft,
        ks::KEY_Right => K::ArrowRight,
        ks::KEY_Up => K::ArrowUp,
        ks::KEY_Down => K::ArrowDown,
        ks::KEY_space => K::Space,
        ks::KEY_F1 => K::F1,
        ks::KEY_F2 => K::F2,
        ks::KEY_F3 => K::F3,
        ks::KEY_F4 => K::F4,
        ks::KEY_F5 => K::F5,
        ks::KEY_F6 => K::F6,
        ks::KEY_F7 => K::F7,
        ks::KEY_F8 => K::F8,
        ks::KEY_F9 => K::F9,
        ks::KEY_F10 => K::F10,
        ks::KEY_F11 => K::F11,
        ks::KEY_F12 => K::F12,
        _ => {
            let c = char::from_u32(xkb::keysym_to_utf32(sym))?;
            if c.is_ascii_alphanumeric() { K::from_name(&c.to_ascii_uppercase().to_string())? } else { return None }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_and_ascii_keys() {
        assert_eq!(egui_key(Keysym::new(xkb::keysyms::KEY_Escape)), Some(egui::Key::Escape));
        assert_eq!(egui_key(Keysym::new(xkb::keysyms::KEY_a)), Some(egui::Key::A));
        assert_eq!(egui_key(Keysym::new(xkb::keysyms::KEY_A)), Some(egui::Key::A));
        assert_eq!(egui_key(Keysym::new(xkb::keysyms::KEY_5)), Some(egui::Key::Num5));
        assert_eq!(egui_key(Keysym::new(xkb::keysyms::KEY_Down)), Some(egui::Key::ArrowDown));
        assert_eq!(egui_key(Keysym::new(xkb::keysyms::KEY_eacute)), None); // é : texte, pas une touche nommée
    }

    #[test]
    fn evdev_offset() {
        assert_eq!(kc(1).raw(), 9); // Échap : evdev 1 → xkb 9
    }
}
