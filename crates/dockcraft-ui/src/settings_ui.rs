//! Menu contextuel du Dock et fenêtre de préférences.
//!
//! * [`ContextMenu`] : petite fenêtre secondaire *immédiate* (la fenêtre du Dock est trop basse pour
//!   héberger un menu egui, qui serait rogné). Ouverte au clic droit sur un séparateur ou le fond du Dock.
//! * [`PrefsWindow`] : fenêtre *différée* (`show_viewport_deferred`) : elle se redessine seule, sans
//!   dépendre de la boucle du Dock, et n'existe — donc ne coûte — rien tant qu'elle est fermée.
//!   L'état partagé (`Arc<Mutex<…>>`) fait le lien : la fenêtre écrit la configuration modifiée et
//!   réveille le Dock, qui l'applique immédiatement puis la sauvegarde.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use dockcraft_core::{
    Config, DockPosition, HideMode, ThemeMode,
    config::{ICON_SIZE_RANGE, MAGNIFICATION_RANGE, MAX_RECENT_APPS, OPACITY_RANGE, REVEAL_DELAY_RANGE},
};
use dockcraft_platform::launch;
use egui::{Align, Color32, CornerRadius, FontId, Key, Layout, Margin, Painter, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, ViewportBuilder, ViewportCommand, ViewportId, pos2, vec2};

// ───────────────────────────── couleurs ─────────────────────────────

#[derive(Clone, Copy)]
struct Colors {
    bg: Color32,
    card: Color32,
    text: Color32,
    dim: Color32,
    line: Color32,
    accent: Color32,
    hover: Color32,
    danger: Color32,
}

fn colors(dark: bool) -> Colors {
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

// ═════════════════════════════ menu contextuel ═════════════════════════════

const MENU_W: f32 = 276.0;
const ROW_H: f32 = 28.0;
const SEP_H: f32 = 11.0;
const MENU_PAD: f32 = 6.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    OpenPrefs,
    Reload,
    Quit,
}

#[derive(Default)]
pub struct MenuOutcome {
    pub close: bool,
    pub action: Option<MenuAction>,
}

pub struct ContextMenu {
    /// Position du clic, en points, repère de l'écran virtuel.
    anchor: Pos2,
    edge: DockPosition,
    monitor: Rect,
    sub_open: bool,
    had_focus: bool,
    opened: Instant,
}

impl ContextMenu {
    pub fn new(anchor: Pos2, edge: DockPosition, monitor: Rect) -> Self {
        Self { anchor, edge, monitor, sub_open: false, had_focus: false, opened: Instant::now() }
    }

    fn size(&self) -> Vec2 {
        let rows = 7.0 + if self.sub_open { 3.0 } else { 0.0 };
        vec2(MENU_W, MENU_PAD * 2.0 + ROW_H * rows + SEP_H)
    }

    /// Le menu s'ouvre du côté de l'écran où il y a de la place : au-dessus d'un Dock en bas, à droite d'un Dock à gauche…
    fn placement(&self) -> Pos2 {
        let s = self.size();
        let a = self.anchor;
        let p = match self.edge {
            DockPosition::Bottom => pos2(a.x - s.x / 2.0, a.y - s.y - 12.0),
            DockPosition::Left => pos2(a.x + 12.0, a.y - s.y / 2.0),
            DockPosition::Right => pos2(a.x - s.x - 12.0, a.y - s.y / 2.0),
        };
        let m = self.monitor.shrink(6.0);
        pos2(p.x.clamp(m.left(), (m.right() - s.x).max(m.left())), p.y.clamp(m.top(), (m.bottom() - s.y).max(m.top())))
    }

    pub fn show(&mut self, ctx: &egui::Context, cfg: &mut Config, dark: bool) -> MenuOutcome {
        let id = ViewportId::from_hash_of("dockcraft-menu");
        let builder = ViewportBuilder::default()
            .with_title("DockCraft")
            .with_app_id("dockcraft-menu")
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_taskbar(false)
            .with_always_on_top()
            .with_inner_size(self.size())
            .with_position(self.placement());

        let mut out = MenuOutcome::default();
        let mut toggle_sub = false;
        ctx.show_viewport_immediate(id, builder, |ui, _class| {
            let c = colors(dark);
            let ctx = ui.ctx().clone();
            let focused = ctx.input(|i| i.viewport().focused);
            self.had_focus |= focused == Some(true);
            if ctx.input(|i| i.key_pressed(Key::Escape) || i.viewport().close_requested()) || (self.had_focus && focused == Some(false) && self.opened.elapsed().as_millis() > 300) {
                out.close = true;
            }

            egui::Frame::NONE.fill(c.card).corner_radius(CornerRadius::from(10.0)).stroke(Stroke::new(1.0, c.line)).inner_margin(Margin::same(MENU_PAD as i8)).show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                let done = |action: Option<MenuAction>, out: &mut MenuOutcome| {
                    out.close = true;
                    out.action = action;
                };

                if menu_row(ui, &c, "Agrandissement", Mark::Check(cfg.dock.magnification_enabled), false) {
                    cfg.dock.magnification_enabled = !cfg.dock.magnification_enabled;
                    done(None, &mut out);
                }
                let auto = cfg.dock.hide_mode != HideMode::AlwaysVisible;
                if menu_row(ui, &c, "Masquage automatique", Mark::Check(auto), false) {
                    cfg.dock.hide_mode = if auto { HideMode::AlwaysVisible } else { HideMode::AutoHide };
                    done(None, &mut out);
                }
                if menu_row(ui, &c, "Position à l'écran", Mark::Submenu(self.sub_open), false) {
                    toggle_sub = true;
                }
                if self.sub_open {
                    for p in DockPosition::ALL {
                        if menu_row(ui, &c, p.label(), Mark::Radio(cfg.dock.position == p), true) {
                            cfg.dock.position = p;
                            done(None, &mut out);
                        }
                    }
                }
                if menu_row(ui, &c, "Réduire dans l'icône de l'application", Mark::Check(cfg.dock.minimize_to_app_icon), false) {
                    cfg.dock.minimize_to_app_icon = !cfg.dock.minimize_to_app_icon;
                    done(None, &mut out);
                }
                menu_separator(ui, &c);
                if menu_row(ui, &c, "Réglages du Dock…", Mark::None, false) {
                    done(Some(MenuAction::OpenPrefs), &mut out);
                }
                if menu_row(ui, &c, "Recharger la configuration", Mark::None, false) {
                    done(Some(MenuAction::Reload), &mut out);
                }
                if menu_row(ui, &c, "Quitter DockCraft", Mark::None, false) {
                    done(Some(MenuAction::Quit), &mut out);
                }
            });
        });

        if toggle_sub {
            // Le sous-menu change la hauteur : on redimensionne et on repositionne la fenêtre (l'ancre reste fixe).
            self.sub_open = !self.sub_open;
            ctx.send_viewport_cmd_to(id, ViewportCommand::InnerSize(self.size()));
            ctx.send_viewport_cmd_to(id, ViewportCommand::OuterPosition(self.placement()));
        }
        out
    }
}

enum Mark {
    None,
    Check(bool),
    Radio(bool),
    Submenu(bool),
}

/// Une ligne de menu façon macOS : survol bleu, coche à gauche, chevron à droite.
fn menu_row(ui: &mut Ui, c: &Colors, label: &str, mark: Mark, indent: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
    let hot = resp.hovered();
    let p = ui.painter();
    if hot {
        p.rect_filled(rect, CornerRadius::from(6.0), c.accent);
    }
    let fg = if hot { Color32::WHITE } else { c.text };
    let text_x = rect.left() + if indent { 44.0 } else { 28.0 };
    let mid = rect.center().y;
    match mark {
        Mark::Check(true) => paint_check(p, pos2(rect.left() + 15.0, mid), fg),
        Mark::Radio(true) => {
            p.circle_filled(pos2(text_x - 15.0, mid), 3.2, fg);
        }
        Mark::Submenu(open) => {
            let x = rect.right() - 14.0;
            let (dx, dy) = if open { (4.0, 2.5) } else { (2.5, 4.0) };
            let pts = if open { [pos2(x - dx, mid - dy + 1.0), pos2(x, mid + dy), pos2(x + dx, mid - dy + 1.0)] } else { [pos2(x - dx, mid - dy), pos2(x + dx, mid), pos2(x - dx, mid + dy)] };
            p.add(Shape::line(pts.to_vec(), Stroke::new(1.6, fg)));
        }
        _ => {}
    }
    p.text(pos2(text_x, mid), egui::Align2::LEFT_CENTER, label, FontId::proportional(13.5), fg);
    resp.clicked()
}

fn paint_check(p: &Painter, c: Pos2, color: Color32) {
    p.add(Shape::line(vec![c + vec2(-4.5, 0.5), c + vec2(-1.5, 3.8), c + vec2(4.5, -3.8)], Stroke::new(1.8, color)));
}

fn menu_separator(ui: &mut Ui, c: &Colors) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), SEP_H), Sense::hover());
    ui.painter().line_segment([pos2(rect.left() + 6.0, rect.center().y), pos2(rect.right() - 6.0, rect.center().y)], Stroke::new(1.0, c.line));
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
    fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Apparence",
            Self::Position => "Position",
            Self::Windows => "Fenêtres & Zones",
            Self::Advanced => "Avancé & CLI",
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

const PREFS_SIZE: Vec2 = vec2(700.0, 580.0);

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
        let builder = ViewportBuilder::default()
            .with_title("Réglages du Dock")
            .with_app_id("dockcraft-prefs")
            .with_inner_size(PREFS_SIZE)
            .with_min_inner_size([620.0, 460.0])
            .with_position(center - PREFS_SIZE / 2.0);
        let shared = Arc::clone(&self.shared);
        let parent = ctx.clone();
        ctx.show_viewport_deferred(self.id, builder, move |ui, _class| draw_prefs(ui, &shared, &parent));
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
        tab_bar(ui, &c, tab);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(rect, 0.0, c.line);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            egui::Frame::NONE.inner_margin(Margin::symmetric(28, 18)).show(ui, |ui| {
                ui.spacing_mut().slider_width = 200.0;
                ui.spacing_mut().item_spacing.y = 14.0;
                match *tab {
                    Tab::Appearance => tab_appearance(ui, &c, cfg),
                    Tab::Position => tab_position(ui, &c, cfg, &env.monitors),
                    Tab::Windows => tab_windows(ui, &c, cfg),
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

fn tab_bar(ui: &mut Ui, c: &Colors, current: &mut Tab) {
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
            p.text(pos2(rect.center().x, rect.bottom() - 15.0), egui::Align2::CENTER_CENTER, t.label(), FontId::proportional(12.5), if selected { c.text } else { c.dim });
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
            // moitié pleine : le motif « contraste »
            let pts: Vec<Pos2> = (0..=16).map(|i| {
                let a = std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * i as f32 / 16.0;
                c + vec2(a.cos(), a.sin()) * 10.0 * -1.0
            }).collect();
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
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(RichText::new(title).size(14.0).color(c.text));
            if let Some(h) = hint {
                ui.label(RichText::new(h).size(11.5).color(c.dim));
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
    let mut changed = false;
    let w = 92.0;
    let (rect, _) = ui.allocate_exact_size(vec2(w * options.len() as f32, 28.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::from(7.0), c.hover);
    for (i, (v, label)) in options.iter().enumerate() {
        let r = Rect::from_min_size(rect.min + vec2(w * i as f32, 0.0), vec2(w, 28.0)).shrink(2.0);
        let resp = ui.interact(r, ui.scope_id().with(("seg", i)), Sense::click());
        let selected = *value == *v;
        if selected {
            ui.painter().rect(r, CornerRadius::from(5.5), c.card, Stroke::new(1.0, c.line), StrokeKind::Inside);
        }
        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, *label, FontId::proportional(12.5), if selected { c.text } else { c.dim });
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
    section_title(ui, c, "Icônes");
    card(ui, c, |ui| {
        row(ui, c, "Taille des icônes", Some("Taille au repos, en points"), |ui| slider_f32(ui, &mut d.icon_size, ICON_SIZE_RANGE, |v| format!("{v:.0} px")));
        divider(ui, c);
        toggle_row(ui, c, "Agrandissement au survol", Some("Courbe gaussienne centrée sur le curseur"), &mut d.magnification_enabled);
        ui.add_enabled_ui(d.magnification_enabled, |ui| {
            row(ui, c, "Zoom de l'agrandissement", None, |ui| slider_f32(ui, &mut d.magnification_scale, MAGNIFICATION_RANGE, |v| format!("× {v:.2}")));
        });
    });
    section_title(ui, c, "Socle");
    card(ui, c, |ui| {
        row(ui, c, "Opacité", Some("Translucidité du fond « verre »"), |ui| slider_f32(ui, &mut d.opacity, OPACITY_RANGE, |v| format!("{:.0} %", v * 100.0)));
        divider(ui, c);
        row(ui, c, "Thème", None, |ui| {
            segmented(ui, c, &mut d.theme, &[(ThemeMode::Auto, "Auto"), (ThemeMode::Light, "Clair"), (ThemeMode::Dark, "Sombre")]);
        });
    });
    section_title(ui, c, "Indicateurs");
    card(ui, c, |ui| {
        toggle_row(ui, c, "Points des applications actives", Some("Petit point sous l'icône d'une application ouverte"), &mut d.show_active_dots);
        divider(ui, c);
        toggle_row(ui, c, "Pastilles de notification", Some("Compteur rouge (dockcraft --badge <app> <n>)"), &mut d.show_badges);
    });
}

fn tab_position(ui: &mut Ui, c: &Colors, cfg: &mut Config, monitors: &[String]) {
    let d = &mut cfg.dock;
    section_title(ui, c, "Bord de l'écran");
    card(ui, c, |ui| {
        ui.vertical_centered(|ui| edge_picker(ui, c, &mut d.position));
    });
    section_title(ui, c, "Écran");
    card(ui, c, |ui| {
        row(ui, c, "Moniteur", Some("Le moniteur principal est toujours en premier"), |ui| {
            let current = monitors.get(d.monitor_index).cloned().unwrap_or_else(|| format!("Écran {} (absent)", d.monitor_index));
            egui::ComboBox::from_id_salt("monitor").selected_text(current).width(240.0).show_ui(ui, |ui| {
                for (i, label) in monitors.iter().enumerate() {
                    ui.selectable_value(&mut d.monitor_index, i, label);
                }
            });
        });
    });
    section_title(ui, c, "Masquage");
    card(ui, c, |ui| {
        row(ui, c, "Mode", None, |ui| {
            segmented(ui, c, &mut d.hide_mode, &[(HideMode::AlwaysVisible, "Visible"), (HideMode::AutoHide, "Auto"), (HideMode::IntelligentDodge, "Intelligent")]);
        });
        let hint = match d.hide_mode {
            HideMode::AlwaysVisible => "Le Dock reste affiché et réserve son espace : les fenêtres maximisées s'arrêtent au-dessus.",
            HideMode::AutoHide => "Le Dock se masque dès que le curseur le quitte ; il réapparaît au contact du bord de l'écran.",
            HideMode::IntelligentDodge => "Le Dock se masque seulement quand la fenêtre active le chevauche.",
        };
        ui.label(RichText::new(hint).size(11.5).color(c.dim));
        divider(ui, c);
        ui.add_enabled_ui(d.hide_mode != HideMode::AlwaysVisible, |ui| {
            row(ui, c, "Délai d'apparition", Some("Temps passé au bord de l'écran avant la réapparition"), |ui| {
                let mut ms = d.reveal_delay_ms as f32;
                slider_f32(ui, &mut ms, *REVEAL_DELAY_RANGE.start() as f32..=*REVEAL_DELAY_RANGE.end() as f32, |v| format!("{v:.0} ms"));
                d.reveal_delay_ms = ms.round() as u64;
            });
        });
    });
}

/// Mini-écran avec trois bords cliquables.
fn edge_picker(ui: &mut Ui, c: &Colors, pos: &mut DockPosition) {
    let (area, _) = ui.allocate_exact_size(vec2(300.0, 196.0), Sense::hover());
    let screen = Rect::from_min_size(pos2(area.center().x - 125.0, area.top() + 6.0), vec2(250.0, 140.0));
    let p = ui.painter();
    p.rect(screen, CornerRadius::from(8.0), c.bg, Stroke::new(2.0, c.dim), StrokeKind::Inside);
    p.rect_filled(Rect::from_center_size(pos2(screen.center().x, screen.bottom() + 8.0), vec2(60.0, 5.0)), CornerRadius::from(2.5), c.dim);

    let zones = [
        (DockPosition::Bottom, Rect::from_min_max(pos2(screen.left() + 46.0, screen.bottom() - 24.0), pos2(screen.right() - 46.0, screen.bottom() - 8.0))),
        (DockPosition::Left, Rect::from_min_max(pos2(screen.left() + 8.0, screen.top() + 26.0), pos2(screen.left() + 24.0, screen.bottom() - 26.0))),
        (DockPosition::Right, Rect::from_min_max(pos2(screen.right() - 24.0, screen.top() + 26.0), pos2(screen.right() - 8.0, screen.bottom() - 26.0))),
    ];
    for (which, r) in zones {
        let resp = ui.interact(r.expand(8.0), ui.scope_id().with(("edge", which as u8)), Sense::click());
        let selected = *pos == which;
        let fill = if selected { c.accent } else if resp.hovered() { c.dim.gamma_multiply(0.55) } else { c.dim.gamma_multiply(0.28) };
        ui.painter().rect_filled(r, CornerRadius::from(7.0), fill);
        if selected {
            // petites icônes dans la barre sélectionnée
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
    ui.painter().text(pos2(area.center().x, area.bottom() - 4.0), egui::Align2::CENTER_BOTTOM, format!("Dock : {}", pos.label().to_lowercase()), FontId::proportional(12.5), c.dim);
}

fn tab_windows(ui: &mut Ui, c: &Colors, cfg: &mut Config) {
    let d = &mut cfg.dock;
    section_title(ui, c, "Zones");
    card(ui, c, |ui| {
        toggle_row(ui, c, "Applications récentes", Some(&format!("Jusqu'à {MAX_RECENT_APPS} applications ouvertes non épinglées, en zone 2")), &mut d.show_recent_apps);
        divider(ui, c);
        toggle_row(ui, c, "Zones strictes", Some("Séparateurs entre apps, récentes et contenus (piles, corbeille). Désactivé : récentes fondues avec les apps"), &mut d.strict_zones);
    });
    section_title(ui, c, "Fenêtres");
    card(ui, c, |ui| {
        toggle_row(ui, c, "Réduire dans l'icône de l'application", Some("Pas d'aperçu de fenêtre réduite en zone 3 : elle reste sur l'icône de son application"), &mut d.minimize_to_app_icon);
        divider(ui, c);
        toggle_row(ui, c, "Liste des fenêtres au survol", Some("Titres des fenêtres sous l'icône survolée (les miniatures d'image viendront plus tard)"), &mut d.hover_window_preview);
    });
}

#[cfg(unix)]
fn is_socket_alive(path: &Path) -> bool {
    std::os::unix::net::UnixStream::connect(path).is_ok()
}

#[cfg(windows)]
fn is_socket_alive(path: &Path) -> bool {
    // À adapter selon le transport IPC Windows (ex. Named Pipe ou chemin accessible).
    std::fs::OpenOptions::new().read(true).write(true).open(path).is_ok()
}

fn tab_advanced(ui: &mut Ui, c: &Colors, cfg: &mut Config, env: &PrefsEnv, reset_confirm: &mut bool, ipc_alive: &mut (Instant, bool)) {
    section_title(ui, c, "Fichier de configuration");
    card(ui, c, |ui| {
        ui.add(egui::Label::new(RichText::new(env.config_path.display().to_string()).monospace().size(12.5).color(c.text)).selectable(true));
        ui.label(RichText::new("Les modifications du fichier sont rechargées à chaud ; celles faites ici y sont enregistrées automatiquement.").size(11.5).color(c.dim));
        ui.horizontal(|ui| {
            if ui.button("Ouvrir dans l'éditeur système").clicked() {
                if !env.config_path.exists() {
                    let _ = cfg.save_atomic(&env.config_path); // xdg-open a besoin d'un fichier existant
                }
                if let Err(e) = launch::open_path(&env.config_path) {
                    tracing::warn!("ouverture de {}: {e}", env.config_path.display());
                }
            }
            if ui.button("Copier le chemin").clicked() {
                ui.ctx().copy_text(env.config_path.display().to_string());
            }
        });
        if let Some(err) = &env.config_error {
            ui.label(RichText::new(format!("⚠ {err}")).size(11.5).color(c.danger));
        }
    });

    section_title(ui, c, "Contrôle à distance (CLI / MCP)");
    card(ui, c, |ui| {
        if ipc_alive.0.elapsed() > Duration::from_secs(1) {
            *ipc_alive = (Instant::now(), env.socket_path.as_deref().is_some_and(is_socket_alive));
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        row(ui, c, "Socket JSON-RPC", None, |ui| {
            let (txt, col) = if ipc_alive.1 { ("à l'écoute", Color32::from_rgb(52, 199, 89)) } else { ("inactif", c.danger) };
            ui.label(RichText::new(txt).size(13.0).color(col));
            let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 4.5, col);
        });
        if let Some(p) = &env.socket_path {
            ui.add(egui::Label::new(RichText::new(p.display().to_string()).monospace().size(12.0).color(c.dim)).selectable(true));
        }
        ui.add(egui::Label::new(RichText::new("dockcraft --state | --pin <app> | --badge <app> <n> | --bounce <app> | --prefs | --reload").monospace().size(11.5).color(c.dim)).selectable(true));
        ui.label(RichText::new(format!("Backend : {} · même socket pour MCP (tools/list, tools/call)", env.backend)).size(11.5).color(c.dim));
    });

    section_title(ui, c, "Réinitialisation");
    card(ui, c, |ui| {
        if *reset_confirm {
            ui.label(RichText::new("Tous les réglages reviennent aux valeurs par défaut. Les applications épinglées et les piles sont conservées.").size(12.5).color(c.text));
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(RichText::new("Confirmer la réinitialisation").color(Color32::WHITE)).fill(c.danger)).clicked() {
                    cfg.reset_settings();
                    *reset_confirm = false;
                }
                if ui.button("Annuler").clicked() {
                    *reset_confirm = false;
                }
            });
        } else if ui.button("Réinitialiser par défaut…").clicked() {
            *reset_confirm = true;
        }
    });
}