//! Fenêtre de préférences (les menus contextuels sont dans `menu_ui` / `menu_builders`).
//!
//! * [`PrefsWindow`] : fenêtre *différée* (`show_viewport_deferred`) : elle se redessine seule, sans
//!   dépendre de la boucle du Dock, et n'existe — donc ne coûte — rien tant qu'elle est fermée.
//!   L'état partagé (`Arc<Mutex<…>>`) fait le lien : la fenêtre écrit la configuration modifiée et
//!   réveille le Dock, qui l'applique immédiatement puis la sauvegarde.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use dockcraft_core::{
    Config, DockPosition, HideMode, ThemeMode,
    config::{ICON_SIZE_RANGE, MAGNIFICATION_RANGE, MAX_RECENT_APPS, OPACITY_RANGE, REVEAL_DELAY_RANGE, RenderBackend},
    i18n::{self, LocaleMeta, Strings},
    ipc::Command,
};
use dockcraft_platform::{autostart, ipc_transport, launch};

use egui::{Align, Color32, CornerRadius, FontId, Layout, Margin, Painter, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, ViewportBuilder, ViewportId, pos2, vec2};

// ───────────────────────────── couleurs ─────────────────────────────

#[derive(Clone, Copy)]
pub(crate) struct Colors {
    pub(crate) bg: Color32,
    pub(crate) card: Color32,
    pub(crate) text: Color32,
    pub(crate) dim: Color32,
    pub(crate) line: Color32,
    pub(crate) accent: Color32,
    pub(crate) hover: Color32,
    pub(crate) danger: Color32,
}

pub(crate) fn colors(dark: bool) -> Colors {
    if dark {
        Colors {
            bg: Color32::from_rgb(30, 31, 37),
            card: Color32::from_rgb(41, 43, 51),
            text: Color32::from_rgb(236, 238, 244),
            dim: Color32::from_rgb(146, 152, 166),
            line: Color32::from_rgba_unmultiplied(255, 255, 255, 24),
            accent: Color32::from_rgb(10, 132, 255),
            hover: Color32::from_rgba_unmultiplied(255, 255, 255, 20),
            danger: Color32::from_rgb(255, 92, 80),
        }
    } else {
        Colors {
            bg: Color32::from_rgb(236, 237, 241),
            card: Color32::from_rgb(252, 252, 253),
            text: Color32::from_rgb(28, 29, 33),
            dim: Color32::from_rgb(112, 117, 130),
            line: Color32::from_rgba_unmultiplied(0, 0, 0, 22),
            accent: Color32::from_rgb(0, 122, 255),
            hover: Color32::from_rgba_unmultiplied(0, 0, 0, 12),
            danger: Color32::from_rgb(214, 48, 36),
        }
    }
}

// ═════════════════════════════ préférences ═════════════════════════════

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Appearance,
    Position,
    Windows,
    Advanced,
}

impl Tab {
    const ALL: [Self; 4] = [Self::Appearance, Self::Position, Self::Windows, Self::Advanced];
    fn label(self, lang: &Option<String>) -> &'static str {
        let s = dockcraft_core::i18n::strings(lang);
        match self {
            Self::Appearance => s.tab_appearance,
            Self::Position => s.tab_position,
            Self::Windows => s.tab_windows,
            Self::Advanced => s.tab_advanced,
        }
    }
    /// Nom accepté par [`Tab::from_name`] et par `dockcraft --prefs`.
    #[cfg(test)]
    pub fn name(self) -> &'static str {
        match self {
            Self::Appearance => "appearance",
            Self::Position => "position",
            Self::Windows => "windows",
            Self::Advanced => "advanced",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name.to_lowercase().as_str() {
            "appearance" | "apparence" => Some(Self::Appearance),
            "position" => Some(Self::Position),
            "windows" | "fenetres" | "fenêtres" | "zones" => Some(Self::Windows),
            "advanced" | "avance" | "avancé" | "cli" => Some(Self::Advanced),
            _ => None,
        }
    }
}

/// Informations de l'environnement affichées par les préférences (mises à jour par le Dock).
#[derive(Clone)]
pub struct PrefsEnv {
    pub config_path: PathBuf,
    pub socket_path: Option<PathBuf>,
    /// Libellés des moniteurs, dans l'ordre de `monitor_index`.
    pub monitors: Vec<String>,
    pub dark: bool,
    pub backend: &'static str,
    /// Dernière erreur de lecture/écriture de config.toml, le cas échéant.
    pub config_error: Option<String>,
    /// Centre de l'écran, en points : position initiale de la fenêtre.
    pub center: Pos2,
    /// `Capabilities::positioning` : `false` (Wayland) grise l'esquive intelligente et les miniatures.
    pub positioning: bool,
}

struct PrefsShared {
    cfg: Config,
    tab: Tab,
    changed: bool,
    close: bool,
    reset_confirm: bool,
    env: PrefsEnv,
    ipc_alive: (Instant, bool),
}

pub struct PrefsWindow {
    id: ViewportId,
    shared: Arc<Mutex<PrefsShared>>,
}

pub(crate) const PREFS_SIZE: Vec2 = vec2(700.0, 580.0);

impl PrefsWindow {
    pub fn new(cfg: &Config, env: PrefsEnv, tab: Tab) -> Self {
        let shared = PrefsShared { cfg: cfg.clone(), tab, changed: false, close: false, reset_confirm: false, env, ipc_alive: (Instant::now() - Duration::from_secs(10), false) };
        Self { id: ViewportId::from_hash_of("dockcraft-prefs"), shared: Arc::new(Mutex::new(shared)) }
    }

    pub fn id(&self) -> ViewportId {
        self.id
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, PrefsShared> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// À appeler à chaque image du Dock tant que la fenêtre doit rester ouverte ; ne rien appeler la ferme.
    pub fn show(&self, ctx: &egui::Context) {
        let center = self.lock().env.center;
        let cfg = self.lock().cfg.clone();
        let s = dockcraft_core::i18n::strings(&cfg.dock.language);
        let builder = ViewportBuilder::default()
            .with_title(s.menu_prefs)
            .with_app_id(crate::app::PREFS_APP_ID)
            .with_inner_size(PREFS_SIZE)
            .with_min_inner_size([620.0, 460.0])
            .with_position(center - PREFS_SIZE / 2.0);
        let shared = Arc::clone(&self.shared);
        let parent = ctx.clone();
        ctx.show_viewport_deferred(self.id, builder, move |ui, _class| draw_prefs(ui, &shared, &parent));
    }

    /// Dessine les préférences dans l'interface racine : fenêtre autonome (`dockcraft --prefs-window`), sans viewport secondaire.
    pub fn show_in_root(&self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        draw_prefs(ui, &self.shared, &ctx);
    }

    /// Configuration modifiée depuis la dernière interrogation (consomme l'indicateur).
    pub fn take_changed(&self) -> Option<Config> {
        let mut g = self.lock();
        std::mem::take(&mut g.changed).then(|| g.cfg.clone())
    }

    /// Rechargement externe de config.toml : la fenêtre affiche la nouvelle configuration.
    pub fn push_config(&self, cfg: &Config) {
        self.lock().cfg = cfg.clone();
    }

    pub fn update_env(&self, env: PrefsEnv) {
        self.lock().env = env;
    }

    pub fn set_tab(&self, tab: Tab) {
        self.lock().tab = tab;
    }

    pub fn closed(&self) -> bool {
        self.lock().close
    }
}

fn draw_prefs(ui: &mut Ui, shared: &Mutex<PrefsShared>, parent: &egui::Context) {
    let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
    let PrefsShared { cfg, tab, changed, close, reset_confirm, env, ipc_alive } = &mut *guard;
    let c = colors(env.dark);
    *ui.visuals_mut() = if env.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    ui.visuals_mut().widgets.hovered.bg_fill = c.hover;

    if ui.ctx().input(|i| i.viewport().close_requested()) {
        *close = true;
        parent.request_repaint_of(ViewportId::ROOT);
    }
    let before = cfg.clone();

    egui::Frame::NONE.fill(c.bg).show(ui, |ui| {
        ui.set_min_size(ui.available_size());
        tab_bar(ui, &c, tab, &cfg.dock.language);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(rect, 0.0, c.line);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            egui::Frame::NONE.inner_margin(Margin::symmetric(28, 18)).show(ui, |ui| {
                ui.spacing_mut().slider_width = 200.0;
                ui.spacing_mut().item_spacing.y = 14.0;
                match *tab {
                    Tab::Appearance => tab_appearance(ui, &c, cfg),
                    Tab::Position => tab_position(ui, &c, cfg, &env.monitors, env.positioning),
                    Tab::Windows => tab_windows(ui, &c, cfg, env.positioning),
                    Tab::Advanced => tab_advanced(ui, &c, cfg, env, reset_confirm, ipc_alive),
                }
            });
        });
    });

    if *cfg != before {
        *changed = true;
        parent.request_repaint_of(ViewportId::ROOT); // le Dock applique et sauvegarde
    }
}

// ───────────────────────────── briques de mise en page ─────────────────────────────

fn tab_bar(ui: &mut Ui, c: &Colors, current: &mut Tab, lang: &Option<String>) {
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        let (w, h) = (104.0, 66.0);
        let total = w * Tab::ALL.len() as f32 + 6.0 * (Tab::ALL.len() as f32 - 1.0);
        ui.add_space(((ui.available_width() - total) / 2.0).max(0.0));
        ui.spacing_mut().item_spacing.x = 6.0;
        for t in Tab::ALL {
            let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
            let selected = *current == t;
            let p = ui.painter();
            if selected {
                p.rect_filled(rect, CornerRadius::from(10.0), c.accent.gamma_multiply(0.18));
            } else if resp.hovered() {
                p.rect_filled(rect, CornerRadius::from(10.0), c.hover);
            }
            let color = if selected { c.accent } else { c.dim };
            paint_tab_icon(p, t, pos2(rect.center().x, rect.top() + 24.0), color);
            p.text(pos2(rect.center().x, rect.bottom() - 15.0), egui::Align2::CENTER_CENTER, t.label(lang), FontId::proportional(12.5), if selected { c.text } else { c.dim });
            if resp.clicked() {
                *current = t;
            }
        }
    });
    ui.add_space(8.0);
}

fn paint_tab_icon(p: &Painter, tab: Tab, c: Pos2, color: Color32) {
    let s = Stroke::new(1.7, color);
    match tab {
        Tab::Appearance => {
            p.circle_stroke(c, 10.0, s);
            let pts: Vec<Pos2> = (0..=16)
                .map(|i| {
                    let a = std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * i as f32 / 16.0;
                    c + vec2(a.cos(), a.sin()) * 10.0 * -1.0
                })
                .collect();
            p.add(Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        Tab::Position => {
            let r = Rect::from_center_size(c, vec2(26.0, 19.0));
            p.rect_stroke(r, CornerRadius::from(3.0), s, StrokeKind::Inside);
            p.rect_filled(Rect::from_min_max(pos2(r.left() + 5.0, r.bottom() - 6.5), pos2(r.right() - 5.0, r.bottom() - 3.0)), CornerRadius::from(1.5), color);
        }
        Tab::Windows => {
            p.rect_stroke(Rect::from_center_size(c + vec2(-3.5, -2.5), vec2(17.0, 13.0)), CornerRadius::from(2.5), s, StrokeKind::Inside);
            p.rect_filled(Rect::from_center_size(c + vec2(3.5, 3.5), vec2(17.0, 13.0)), CornerRadius::from(2.5), color.gamma_multiply(0.35));
            p.rect_stroke(Rect::from_center_size(c + vec2(3.5, 3.5), vec2(17.0, 13.0)), CornerRadius::from(2.5), s, StrokeKind::Inside);
        }
        Tab::Advanced => {
            p.circle_stroke(c, 5.0, s);
            for i in 0..8 {
                let a = std::f32::consts::TAU * i as f32 / 8.0;
                let d = vec2(a.cos(), a.sin());
                p.line_segment([c + d * 8.0, c + d * 11.5], Stroke::new(2.4, color));
            }
            p.circle_stroke(c, 8.0, s);
        }
    }
}

/// Groupe de réglages (carte arrondie).
fn card(ui: &mut Ui, c: &Colors, add: impl FnOnce(&mut Ui)) {
    let w = ui.available_width();
    egui::Frame::NONE.fill(c.card).corner_radius(CornerRadius::from(10.0)).stroke(Stroke::new(1.0, c.line)).inner_margin(Margin::symmetric(16, 12)).show(ui, |ui| {
        ui.set_width(w - 34.0);
        ui.spacing_mut().item_spacing.y = 8.0;
        add(ui);
    });
}

/// Avertissement en rouge : un triangle tracé au painter, puis le texte. Le caractère « ⚠ » n'existe pas dans les
/// polices embarquées d'egui (il s'affichait comme un carré) : l'icône ne dépend d'aucun glyphe.
fn warning(ui: &mut Ui, c: &Colors, text: &str) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (rect, _) = ui.allocate_exact_size(vec2(15.0, 15.0), Sense::hover());
        let (p, x) = (ui.painter(), rect.center().x);
        let outline = vec![pos2(x, rect.top() + 1.0), pos2(rect.right() - 0.5, rect.bottom() - 1.5), pos2(rect.left() + 0.5, rect.bottom() - 1.5)];
        p.add(Shape::convex_polygon(outline, Color32::TRANSPARENT, Stroke::new(1.4, c.danger)));
        p.line_segment([pos2(x, rect.top() + 5.5), pos2(x, rect.bottom() - 6.0)], Stroke::new(1.4, c.danger));
        p.circle_filled(pos2(x, rect.bottom() - 4.0), 0.9, c.danger);
        ui.add(egui::Label::new(RichText::new(text).size(11.5).color(c.danger)).wrap());
    });
}

fn section_title(ui: &mut Ui, c: &Colors, text: &str) {
    ui.label(RichText::new(text.to_uppercase()).size(11.0).color(c.dim).strong());
}

fn divider(ui: &mut Ui, c: &Colors) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, c.line);
}

/// Ligne « libellé à gauche, contrôle à droite ».
fn row(ui: &mut Ui, c: &Colors, title: &str, hint: Option<&str>, control: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        let text_max_w = (ui.available_width() - 295.0).max(160.0);
        ui.vertical(|ui| {
            ui.set_max_width(text_max_w);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add(egui::Label::new(RichText::new(title).size(14.0).color(c.text)).wrap());
            if let Some(h) = hint {
                ui.add(egui::Label::new(RichText::new(h).size(11.5).color(c.dim)).wrap());
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), control);
    });
}

/// Interrupteur façon macOS.
fn toggle(ui: &mut Ui, c: &Colors, on: &mut bool) {
    let (rect, resp) = ui.allocate_exact_size(vec2(40.0, 23.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
    }
    let t = ui.ctx().animate_bool_with_time(resp.id, *on, 0.12);
    let p = ui.painter();
    let off = if ui.visuals().dark_mode { Color32::from_gray(78) } else { Color32::from_gray(206) };
    p.rect_filled(rect, CornerRadius::from(11.5), off.lerp_to_gamma(c.accent, t));
    let x = egui::lerp((rect.left() + 11.5)..=(rect.right() - 11.5), t);
    p.circle_filled(pos2(x, rect.center().y), 9.2, Color32::WHITE);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

fn toggle_row(ui: &mut Ui, c: &Colors, title: &str, hint: Option<&str>, value: &mut bool) {
    row(ui, c, title, hint, |ui| toggle(ui, c, value));
}

/// Contrôle segmenté ; renvoie `true` si la valeur a changé.
fn segmented<T: PartialEq + Copy>(ui: &mut Ui, c: &Colors, value: &mut T, options: &[(T, &str)]) -> bool {
    segmented_gated(ui, c, value, options, None)
}

/// Comme [`segmented`], avec au besoin une option grisée et non cliquable (et la raison en infobulle).
fn segmented_gated<T: PartialEq + Copy>(ui: &mut Ui, c: &Colors, value: &mut T, options: &[(T, &str)], blocked: Option<(T, &str)>) -> bool {
    let mut changed = false;
    let w = 92.0;
    let (rect, _) = ui.allocate_exact_size(vec2(w * options.len() as f32, 28.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::from(7.0), c.hover);
    let salt = rect.min.y.to_bits();
    for (i, (v, label)) in options.iter().enumerate() {
        let r = Rect::from_min_size(rect.min + vec2(w * i as f32, 0.0), vec2(w, 28.0)).shrink(2.0);
        let reason = blocked.filter(|(b, _)| b == v).map(|(_, why)| why);
        let sense = if reason.is_some() { Sense::hover() } else { Sense::click() };
        let mut resp = ui.interact(r, ui.scope_id().with(("seg", salt, i)), sense);
        if let Some(why) = reason {
            resp = resp.on_hover_text(why);
        }
        let selected = *value == *v;
        if selected {
            ui.painter().rect(r, CornerRadius::from(5.5), c.card, Stroke::new(1.0, c.line), StrokeKind::Inside);
        }
        ui.painter().text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            *label,
            FontId::proportional(12.5),
            if selected {
                c.text
            } else if reason.is_some() {
                c.dim.gamma_multiply(0.45)
            } else {
                c.dim
            },
        );
        if resp.clicked() && !selected {
            *value = *v;
            changed = true;
        }
    }
    changed
}

fn slider_f32(ui: &mut Ui, value: &mut f32, range: std::ops::RangeInclusive<f32>, format: impl Fn(f64) -> String + 'static) {
    ui.add(egui::Slider::new(value, range).custom_formatter(move |v, _| format(v)).custom_parser(|s| s.trim().trim_end_matches(['%', 'p', 'x', ' ']).replace(',', ".").parse::<f64>().ok()));
}

// ───────────────────────────── onglets ─────────────────────────────

fn tab_appearance(ui: &mut Ui, c: &Colors, cfg: &mut Config) {
    let d = &mut cfg.dock;
    let s = dockcraft_core::i18n::strings(&d.language);
    section_title(ui, c, s.section_icons);
    card(ui, c, |ui| {
        row(ui, c, s.label_icon_size, Some(s.hint_icon_size), |ui| slider_f32(ui, &mut d.icon_size, ICON_SIZE_RANGE, |v| format!("{v:.0} px")));
        divider(ui, c);
        toggle_row(ui, c, s.label_magnification, Some(s.hint_magnification), &mut d.magnification_enabled);
        ui.add_enabled_ui(d.magnification_enabled, |ui| {
            row(ui, c, s.label_zoom, None, |ui| slider_f32(ui, &mut d.magnification_scale, MAGNIFICATION_RANGE, |v| format!("× {v:.2}")));
        });
    });
    section_title(ui, c, s.section_shelf);
    card(ui, c, |ui| {
        row(ui, c, s.label_opacity, Some(s.hint_opacity), |ui| slider_f32(ui, &mut d.opacity, OPACITY_RANGE, |v| format!("{:.0} %", v * 100.0)));
        divider(ui, c);
        row(ui, c, s.label_theme, None, |ui| {
            segmented(ui, c, &mut d.theme, &[(ThemeMode::Auto, s.theme_auto), (ThemeMode::Light, s.theme_light), (ThemeMode::Dark, s.theme_dark)]);
        });
        divider(ui, c);
        row(ui, c, s.label_language, None, |ui| language_picker(ui, s.lang_auto, &mut d.language));
    });
    section_title(ui, c, s.section_indicators);
    card(ui, c, |ui| {
        toggle_row(ui, c, s.label_active_dots, Some(s.hint_active_dots), &mut d.show_active_dots);
        divider(ui, c);
        toggle_row(ui, c, s.label_badges, Some(s.hint_badges), &mut d.show_badges);
    });
}

/// Menu déroulant : « Automatique (langue détectée) », puis toutes les langues installées.
fn language_picker(ui: &mut Ui, auto: &str, language: &mut Option<String>) {
    let locales = i18n::available_locales();
    let automatic = format!("{auto} ({})", i18n::detected_locale().name);
    let entry = |l: &LocaleMeta| format!("{} ({})", l.name, l.code);
    let selected = match language.as_deref() {
        None => automatic.clone(),
        // Code sans fichier installé : on le montre tel quel (les textes sont en anglais) sans modifier la configuration.
        Some(code) => locales.iter().find(|l| l.code == code).map_or_else(|| format!("{code} (?)"), entry),
    };
    egui::ComboBox::from_id_salt("lang").selected_text(selected).width(200.0).show_ui(ui, |ui| {
        ui.selectable_value(language, None, automatic);
        for l in &locales {
            ui.selectable_value(language, Some(l.code.clone()), entry(l));
        }
    });
}

fn tab_position(ui: &mut Ui, c: &Colors, cfg: &mut Config, monitors: &[String], positioning: bool) {
    let d = &mut cfg.dock;
    let s = dockcraft_core::i18n::strings(&d.language);
    section_title(ui, c, s.section_edge);
    card(ui, c, |ui| {
        ui.vertical_centered(|ui| edge_picker(ui, c, &mut d.position, &d.language));
    });
    section_title(ui, c, s.section_monitor);
    card(ui, c, |ui| {
        row(ui, c, s.label_monitor, Some(s.hint_monitor), |ui| {
            let current = monitors.get(d.monitor_index).cloned().unwrap_or_else(|| (s.monitor_absent)(d.monitor_index));
            egui::ComboBox::from_id_salt("monitor").selected_text(current).width(240.0).show_ui(ui, |ui| {
                for (i, label) in monitors.iter().enumerate() {
                    ui.selectable_value(&mut d.monitor_index, i, label);
                }
            });
        });
    });
    section_title(ui, c, s.section_hide);
    card(ui, c, |ui| {
        row(ui, c, s.label_hide_mode, None, |ui| {
            // Affiche la valeur effective ; config.toml n'est modifié que sur un clic.
            let mut shown = d.hide_mode.effective(positioning);
            let blocked = (!positioning).then_some((HideMode::IntelligentDodge, s.wayland_no_dodge));
            if segmented_gated(ui, c, &mut shown, &[(HideMode::AlwaysVisible, s.hide_always), (HideMode::AutoHide, s.hide_auto), (HideMode::IntelligentDodge, s.hide_intelligent)], blocked) {
                d.hide_mode = shown;
            }
        });
        let hint = match d.hide_mode.effective(positioning) {
            HideMode::AlwaysVisible => s.hint_hide_always,
            HideMode::AutoHide => s.hint_hide_auto,
            HideMode::IntelligentDodge => s.hint_hide_intelligent,
        };
        ui.label(RichText::new(hint).size(11.5).color(c.dim));
        divider(ui, c);
        ui.add_enabled_ui(d.hide_mode != HideMode::AlwaysVisible, |ui| {
            row(ui, c, s.label_reveal_delay, Some(s.hint_reveal_delay), |ui| {
                let mut ms = d.reveal_delay_ms as f32;
                slider_f32(ui, &mut ms, *REVEAL_DELAY_RANGE.start() as f32..=*REVEAL_DELAY_RANGE.end() as f32, |v| format!("{v:.0} ms"));
                d.reveal_delay_ms = ms.round() as u64;
            });
        });
    });
}

/// Mini-écran avec trois bords cliquables.
fn edge_picker(ui: &mut Ui, c: &Colors, pos: &mut DockPosition, lang: &Option<String>) {
    let (area, _) = ui.allocate_exact_size(vec2(300.0, 196.0), Sense::hover());
    let screen = Rect::from_min_size(pos2(area.center().x - 125.0, area.top() + 6.0), vec2(250.0, 140.0));
    let p = ui.painter();
    p.rect(screen, CornerRadius::from(8.0), c.bg, Stroke::new(2.0, c.dim), StrokeKind::Inside);
    p.rect_filled(Rect::from_center_size(pos2(screen.center().x, screen.bottom() + 8.0), vec2(60.0, 5.0)), CornerRadius::from(2.5), c.dim);

    let zones = [
        (DockPosition::Top, Rect::from_min_max(pos2(screen.left() + 46.0, screen.top() + 8.0), pos2(screen.right() - 46.0, screen.top() + 24.0))),
        (DockPosition::Bottom, Rect::from_min_max(pos2(screen.left() + 46.0, screen.bottom() - 24.0), pos2(screen.right() - 46.0, screen.bottom() - 8.0))),
        (DockPosition::Left, Rect::from_min_max(pos2(screen.left() + 8.0, screen.top() + 26.0), pos2(screen.left() + 24.0, screen.bottom() - 26.0))),
        (DockPosition::Right, Rect::from_min_max(pos2(screen.right() - 24.0, screen.top() + 26.0), pos2(screen.right() - 8.0, screen.bottom() - 26.0))),
    ];

    for (which, r) in zones {
        let resp = ui.interact(r.expand(8.0), ui.scope_id().with(("edge", which as u8)), Sense::click());
        let selected = *pos == which;
        let fill = if selected {
            c.accent
        } else if resp.hovered() {
            c.dim.gamma_multiply(0.55)
        } else {
            c.dim.gamma_multiply(0.28)
        };
        ui.painter().rect_filled(r, CornerRadius::from(7.0), fill);
        if selected {
            let horizontal = which.is_horizontal();
            for i in 0..5 {
                let t = (i as f32 + 0.5) / 5.0;
                let center = if horizontal { pos2(egui::lerp(r.left()..=r.right(), t), r.center().y) } else { pos2(r.center().x, egui::lerp(r.top()..=r.bottom(), t)) };
                ui.painter().circle_filled(center, 2.3, Color32::from_white_alpha(230));
            }
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            *pos = which;
        }
    }
    ui.painter().text(
        pos2(area.center().x, area.bottom() - 4.0),
        egui::Align2::CENTER_BOTTOM,
        dockcraft_core::i18n::strings(lang).dock_position.replace("{value}", &pos.label(lang).to_lowercase()),
        FontId::proportional(12.5),
        c.dim,
    );
}

fn tab_windows(ui: &mut Ui, c: &Colors, cfg: &mut Config, positioning: bool) {
    let d = &mut cfg.dock;
    let s = dockcraft_core::i18n::strings(&d.language);
    section_title(ui, c, s.section_zones);
    card(ui, c, |ui| {
        toggle_row(ui, c, s.label_recent_apps, Some(&(s.recent_apps_hint)(MAX_RECENT_APPS)), &mut d.show_recent_apps);
        divider(ui, c);
        toggle_row(ui, c, s.label_strict_zones, Some(s.hint_strict_zones), &mut d.strict_zones);
    });
    section_title(ui, c, s.section_windows);
    card(ui, c, |ui| {
        toggle_row(ui, c, s.label_minimize_to_app, Some(s.hint_minimize_to_app), &mut d.minimize_to_app_icon);
        divider(ui, c);
        row(ui, c, s.label_active_click, Some(s.hint_active_click), |ui| {
            use dockcraft_core::config::ActiveClickAction;
            segmented(
                ui,
                c,
                &mut d.active_click_action,
                &[(ActiveClickAction::None, s.click_none), (ActiveClickAction::MinimizeActive, s.click_minimize_active), (ActiveClickAction::MinimizeAll, s.click_minimize_all)],
            );
        });
        divider(ui, c);
        row(ui, c, s.label_window_list, Some(s.hint_window_list), |ui| {
            use dockcraft_core::config::HoverPreviewMode;
            let mut shown = d.hover_window_preview.effective(positioning);
            let blocked = (!positioning).then_some((HoverPreviewMode::Thumbnails, s.wayland_no_thumbnails));
            if segmented_gated(ui, c, &mut shown, &[(HoverPreviewMode::Off, s.preview_off), (HoverPreviewMode::List, s.preview_list), (HoverPreviewMode::Thumbnails, s.preview_thumbnails)], blocked) {
                d.hover_window_preview = shown;
            }
        });
    });
}

fn tab_advanced(ui: &mut Ui, c: &Colors, cfg: &mut Config, env: &PrefsEnv, reset_confirm: &mut bool, ipc_alive: &mut (Instant, bool)) {
    let s = dockcraft_core::i18n::strings(&cfg.dock.language);

    startup_section(ui, c, s);
    render_section(ui, c, s, cfg);
    config_file_section(ui, c, s, cfg, env);
    remote_section(ui, c, s, env, ipc_alive);
    reset_section(ui, c, s, cfg, reset_confirm);
    about_section(ui, c, s, cfg, env);
}

fn startup_section(ui: &mut Ui, c: &Colors, s: &Strings) {
    section_title(ui, c, s.section_startup);
    card(ui, c, |ui| {
        let mut enabled = autostart::is_enabled();
        let before = enabled;
        toggle_row(ui, c, s.label_autostart, Some(s.hint_autostart), &mut enabled);
        if enabled != before
            && let Err(e) = autostart::set_enabled(enabled)
        {
            tracing::warn!("démarrage automatique: {e}");
        }
    });
}

fn render_section(ui: &mut Ui, c: &Colors, s: &Strings, cfg: &mut Config) {
    section_title(ui, c, s.section_render);
    card(ui, c, |ui| {
        row(ui, c, s.label_render, Some(s.hint_render), |ui| {
            segmented(ui, c, &mut cfg.render.backend, &[(RenderBackend::Glow, "Glow"), (RenderBackend::Wgpu, "wgpu")]);
        });
        ui.label(RichText::new(s.hint_render_restart).size(11.5).color(c.dim));
        if cfg.render.backend == RenderBackend::Wgpu {
            warning(ui, c, s.warn_render_wgpu);
        }
    });
}

fn config_file_section(ui: &mut Ui, c: &Colors, s: &Strings, cfg: &Config, env: &PrefsEnv) {
    section_title(ui, c, s.section_config_file);
    card(ui, c, |ui| {
        ui.add(egui::Label::new(RichText::new(env.config_path.display().to_string()).monospace().size(12.5).color(c.text)).selectable(true));
        ui.label(RichText::new(s.hint_config_file).size(11.5).color(c.dim));
        ui.horizontal(|ui| {
            if ui.button(s.btn_open_editor).clicked() {
                if !env.config_path.exists() {
                    let _ = cfg.save_atomic(&env.config_path);
                }
                if let Err(e) = launch::open_path(&env.config_path) {
                    tracing::warn!("ouverture de {}: {e}", env.config_path.display());
                }
            }
            if ui.button(s.btn_copy_path).clicked() {
                ui.ctx().copy_text(env.config_path.display().to_string());
            }
        });
        if let Some(err) = &env.config_error {
            warning(ui, c, err);
        }
    });
}

fn remote_section(ui: &mut Ui, c: &Colors, s: &Strings, env: &PrefsEnv, ipc_alive: &mut (Instant, bool)) {
    section_title(ui, c, s.section_remote);
    card(ui, c, |ui| {
        if ipc_alive.0.elapsed() > Duration::from_secs(1) {
            let alive = env.socket_path.as_ref().is_some_and(|p| ipc_transport::request(p, &Command::State, Duration::from_millis(300)).is_ok());
            *ipc_alive = (Instant::now(), alive);
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        row(ui, c, s.label_socket, None, |ui| {
            let (txt, col) = if ipc_alive.1 { (s.status_listening, Color32::from_rgb(52, 199, 89)) } else { (s.status_inactive, c.danger) };
            ui.label(RichText::new(txt).size(13.0).color(col));
            let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 4.5, col);
        });
        if let Some(p) = &env.socket_path {
            ui.add(egui::Label::new(RichText::new(p.display().to_string()).monospace().size(12.0).color(c.dim)).selectable(true));
        }
        ui.add(egui::Label::new(RichText::new("dockcraft --state | --pin <app> | --badge <app> <n> | --bounce <app> | --prefs | --reload").monospace().size(11.5).color(c.dim)).selectable(true));
        ui.label(RichText::new(s.backend_line.replace("{backend}", env.backend)).size(11.5).color(c.dim));
    });
}

fn reset_section(ui: &mut Ui, c: &Colors, s: &Strings, cfg: &mut Config, reset_confirm: &mut bool) {
    section_title(ui, c, s.section_reset);
    card(ui, c, |ui| {
        if *reset_confirm {
            ui.label(RichText::new(s.hint_reset).size(12.5).color(c.text));
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(RichText::new(s.btn_confirm_reset).color(Color32::WHITE)).fill(c.danger)).clicked() {
                    cfg.reset_settings();
                    *reset_confirm = false;
                }
                if ui.button(s.btn_cancel).clicked() {
                    *reset_confirm = false;
                }
            });
        } else if ui.button(s.btn_reset).clicked() {
            *reset_confirm = true;
        }
    });
}

fn about_section(ui: &mut Ui, c: &Colors, s: &Strings, cfg: &Config, env: &PrefsEnv) {
    section_title(ui, c, s.section_about);
    card(ui, c, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("DockCraft").size(15.0).color(c.text).strong());
            ui.label(RichText::new(format!("v{} · GPL-3.0", env!("CARGO_PKG_VERSION"))).size(12.5).color(c.accent).strong());
        });
        ui.label(RichText::new(s.about_desc).size(12.0).color(c.dim));
        divider(ui, c);
        row(ui, c, s.label_author, None, |ui| {
            ui.label(RichText::new("Pierre-Guillaume Bufferne").size(13.0).color(c.text));
        });
        divider(ui, c);
        ui.horizontal(|ui| {
            if ui.button(s.btn_github).clicked() {
                let _ = launch::open_path(std::path::Path::new("https://github.com/pgbufferne/DockCraft"));
            }
            if ui.button(s.btn_report_bug).clicked() {
                let _ = launch::open_path(std::path::Path::new("https://github.com/pgbufferne/DockCraft/issues/new"));
            }
            if ui.button(s.btn_copy_sysinfo).clicked() {
                let info =
                    format!("DockCraft v{} ({} / {}, backend: {}, renderer: {})", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH, env.backend, cfg.render.backend.name());
                ui.ctx().copy_text(info);
            }
        });
    });
}

#[cfg(test)]
mod tab_tests {
    use super::*;

    #[test]
    fn tab_names_round_trip() {
        for tab in Tab::ALL {
            assert_eq!(Tab::from_name(tab.name()), Some(tab));
        }
    }
}
