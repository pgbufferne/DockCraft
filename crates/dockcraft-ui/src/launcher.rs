//! Lanceur d'applications intégré : fenêtre secondaire (viewport egui) avec recherche et grille.
//! Ouverte par le premier bouton du Dock ; remplacée par `dock.launcher_command` si elle est définie.

use std::{sync::Arc, time::Instant};

use dockcraft_core::{IconRef, PxRect};
use dockcraft_platform::{AppEntry, AppIndex, DesktopBackend, window};
use egui::{Color32, CornerRadius, FontId, Key, Rect, Sense, Stroke, StrokeKind, pos2, vec2};

use crate::icons::IconLoader;

const WIDTH: f32 = 760.0;
const HEIGHT: f32 = 500.0;
const COLUMNS: usize = 6;
const ICON: f32 = 52.0;
const ROW_H: f32 = 104.0;

pub enum Outcome {
    Keep,
    Close,
    Launch(Arc<AppEntry>),
}

pub struct Launcher {
    query: String,
    /// (texte de recherche en minuscules, entrée), triées par nom.
    entries: Vec<(String, Arc<AppEntry>)>,
    selected: usize,
    scroll_to_selected: bool,
    focus_search: bool,
    had_focus: bool,
    styled: bool,
    opened: Instant,
}

impl Launcher {
    pub fn new(index: &AppIndex) -> Self {
        let mut entries: Vec<(String, Arc<AppEntry>)> = index
            .entries()
            .into_iter()
            .filter(|e| !e.no_display)
            .map(|e| {
                let hay = format!("{} {} {}", e.name, e.generic_name.as_deref().unwrap_or(""), e.id.trim_end_matches(".desktop")).to_lowercase();
                (hay, e)
            })
            .collect();
        entries.sort_by_key(|(_, e)| e.name.to_lowercase());
        Self { query: String::new(), entries, selected: 0, scroll_to_selected: false, focus_search: true, had_focus: false, styled: false, opened: Instant::now() }
    }

    /// Entrées correspondant à tous les mots de la requête (copie de simples `Arc`).
    fn filtered(&self) -> Vec<Arc<AppEntry>> {
        let q = self.query.trim().to_lowercase();
        self.entries.iter().filter(|(hay, _)| q.split_whitespace().all(|w| hay.contains(w))).map(|(_, e)| Arc::clone(e)).collect()
    }

    /// Dessine la fenêtre (à appeler à chaque image tant qu'elle doit rester ouverte).
    // Fonction de dessin appelée à chaque image : ses paramètres sont tous nécessaires et indépendants.
    #[allow(clippy::too_many_arguments)]
    pub fn show(&mut self, ctx: &egui::Context, backend: &dyn DesktopBackend, icons: &mut IconLoader, dark: bool, monitor: PxRect, ppp: f32, lang: &Option<String>) -> Outcome {
        let s = dockcraft_core::i18n::strings(lang);
        let builder = popup_viewport(s.applications, monitor, ppp);

        let mut outcome = Outcome::Keep;
        let mut launcher_hovered = false;
        ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("dockcraft-launcher"), builder, |ui, _class| {
            let ctx = ui.ctx().clone();
            launcher_hovered = ctx.input(|i| i.pointer.hover_pos().is_some());
            if !self.styled {
                window::style_launcher_popup(backend, &(s.applications.to_owned() + " — DockCraft"));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                self.styled = true;
            }
            let colors = PopupColors::new(dark);

            if self.should_close(&ctx) {
                outcome = Outcome::Close;
            }
            self.move_selection(&ctx);
            let enter = ctx.input(|i| i.key_pressed(Key::Enter));

            egui::Frame::NONE.fill(colors.bg).corner_radius(CornerRadius::from(18.0)).stroke(Stroke::new(1.0, colors.border)).inner_margin(egui::Margin::same(18)).show(ui, |ui| {
                ui.visuals_mut().override_text_color = Some(colors.fg);
                self.search_field(ui, s.search_hint);
                ui.add_space(10.0);

                let list = self.filtered();
                if list.is_empty() {
                    let available = ui.available_size();
                    ui.allocate_ui_with_layout(available, egui::Layout::centered_and_justified(egui::Direction::TopDown), |ui| {
                        ui.label(egui::RichText::new(s.no_apps).color(colors.dim).size(16.0));
                    });
                    return;
                }
                self.selected = self.selected.min(list.len() - 1);

                self.grid(ui, &list, icons, ppp, &colors, &mut outcome);
                if enter && let Some(e) = list.get(self.selected) {
                    outcome = Outcome::Launch(Arc::clone(e));
                }
            });
        });

        if !launcher_hovered && backend.any_pointer_button_down() && self.opened.elapsed().as_millis() > 250 {
            outcome = Outcome::Close;
        }
        outcome
    }

    /// Fermeture : Échap, demande du WM, ou perte du focus après l'avoir eu.
    fn should_close(&mut self, ctx: &egui::Context) -> bool {
        let focused = ctx.input(|i| i.viewport().focused);
        self.had_focus |= focused == Some(true);
        ctx.input(|i| i.key_pressed(Key::Escape) || i.viewport().close_requested()) || (self.had_focus && focused == Some(false) && self.opened.elapsed().as_millis() > 400)
    }

    /// Navigation clavier.
    fn move_selection(&mut self, ctx: &egui::Context) {
        let total = self.filtered().len();
        let moved = ctx.input(|i| {
            let mut d: i64 = 0;
            if i.key_pressed(Key::ArrowRight) {
                d += 1
            }
            if i.key_pressed(Key::ArrowLeft) {
                d -= 1
            }
            if i.key_pressed(Key::ArrowDown) {
                d += COLUMNS as i64
            }
            if i.key_pressed(Key::ArrowUp) {
                d -= COLUMNS as i64
            }
            d
        });
        if moved != 0 && total > 0 {
            self.selected = (self.selected as i64 + moved).clamp(0, total as i64 - 1) as usize;
            self.scroll_to_selected = true;
        }
    }

    fn search_field(&mut self, ui: &mut egui::Ui, hint: &str) {
        let search = ui.add(egui::TextEdit::singleline(&mut self.query).hint_text(hint).font(FontId::proportional(19.0)).desired_width(f32::INFINITY).margin(egui::Margin::symmetric(10, 8)));
        if self.focus_search || !search.has_focus() {
            search.request_focus();
            self.focus_search = false;
        }
        if search.changed() {
            self.selected = 0;
            self.scroll_to_selected = true;
        }
    }

    /// Grille défilante des applications ; seules les rangées visibles sont dessinées.
    fn grid(&mut self, ui: &mut egui::Ui, list: &[Arc<AppEntry>], icons: &mut IconLoader, ppp: f32, colors: &PopupColors, outcome: &mut Outcome) {
        let rows = list.len().div_ceil(COLUMNS);
        let cell_w = (ui.available_width() - 14.0) / COLUMNS as f32;
        let px = (ICON * ppp).ceil() as u32;

        let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]);
        if std::mem::take(&mut self.scroll_to_selected) {
            let pitch = ROW_H + ui.spacing().item_spacing.y;
            area = area.vertical_scroll_offset(((self.selected / COLUMNS) as f32 * pitch - (HEIGHT - 150.0) / 2.0 + ROW_H / 2.0).max(0.0));
        }
        area.show_rows(ui, ROW_H, rows, |ui, range| {
            for row in range {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for col in 0..COLUMNS {
                        let i = row * COLUMNS + col;
                        let Some(entry) = list.get(i) else { break };
                        self.tile(ui, (i, entry), icons, (cell_w, px), colors, outcome);
                    }
                });
            }
        });
    }

    fn tile(&mut self, ui: &mut egui::Ui, (i, entry): (usize, &Arc<AppEntry>), icons: &mut IconLoader, (cell_w, px): (f32, u32), colors: &PopupColors, outcome: &mut Outcome) {
        let (rect, resp) = ui.allocate_exact_size(vec2(cell_w, ROW_H), Sense::click());
        let selected = i == self.selected;
        if selected || resp.hovered() {
            ui.painter().rect(rect.shrink(3.0), CornerRadius::from(12.0), if selected { colors.accent } else { colors.accent.gamma_multiply(0.5) }, Stroke::NONE, StrokeKind::Inside);
        }
        let icon_rect = Rect::from_center_size(pos2(rect.center().x, rect.top() + 14.0 + ICON / 2.0), vec2(ICON, ICON));
        let icon = IconRef::Named(entry.icon.clone().unwrap_or_else(|| "application-x-executable".into()));
        match icons.texture(&icon, px) {
            Some(tex) => {
                ui.painter().image(tex, icon_rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
            None => {
                ui.painter().rect_filled(icon_rect.shrink(4.0), CornerRadius::from(12.0), colors.dim.gamma_multiply(0.35));
            }
        }
        let name: String = if entry.name.chars().count() > 26 { entry.name.chars().take(25).collect::<String>() + "…" } else { entry.name.clone() };
        let galley = ui.painter().layout(name, FontId::proportional(12.5), colors.fg, cell_w - 12.0);
        ui.painter().galley(pos2(rect.center().x - galley.size().x / 2.0, rect.top() + 14.0 + ICON + 8.0), galley, colors.fg);
        if resp.clicked() {
            *outcome = Outcome::Launch(Arc::clone(entry));
        }
        if resp.hovered() && ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
            self.selected = i;
        }
    }
}

/// Fenêtre du lanceur, centrée sur le moniteur (légèrement au-dessus du milieu).
fn popup_viewport(title: &str, monitor: PxRect, ppp: f32) -> egui::ViewportBuilder {
    let (mx, my, mw, mh) = (monitor.x as f32 / ppp, monitor.y as f32 / ppp, monitor.w as f32 / ppp, monitor.h as f32 / ppp);
    egui::ViewportBuilder::default()
        .with_title(title.to_owned() + " — DockCraft")
        .with_app_id("dockcraft-launcher")
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        .with_taskbar(false)
        .with_always_on_top()
        .with_window_type(egui::X11WindowType::Normal)
        .with_inner_size([WIDTH, HEIGHT])
        .with_position([mx + (mw - WIDTH) / 2.0, my + (mh - HEIGHT) / 2.0 - 40.0])
}

struct PopupColors {
    bg: Color32,
    fg: Color32,
    dim: Color32,
    accent: Color32,
    border: Color32,
}

impl PopupColors {
    fn new(dark: bool) -> Self {
        let (bg, fg, dim, accent, border) = if dark {
            (
                Color32::from_rgba_unmultiplied(30, 32, 40, 242),
                Color32::from_rgb(236, 238, 244),
                Color32::from_rgb(150, 156, 170),
                Color32::from_rgba_unmultiplied(120, 150, 255, 70),
                Color32::from_rgba_unmultiplied(255, 255, 255, 40),
            )
        } else {
            (
                Color32::from_rgba_unmultiplied(248, 249, 252, 242),
                Color32::from_rgb(30, 32, 38),
                Color32::from_rgb(110, 116, 130),
                Color32::from_rgba_unmultiplied(60, 100, 230, 60),
                Color32::from_rgba_unmultiplied(0, 0, 0, 40),
            )
        };
        Self { bg, fg, dim, accent, border }
    }
}
