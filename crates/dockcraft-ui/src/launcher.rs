//! Lanceur d'applications intégré : fenêtre secondaire (viewport egui) avec recherche et grille.
//! Ouverte par le premier bouton du Dock ; remplacée par `dock.launcher_command` si elle est définie.

use std::{sync::Arc, time::Instant};

use dockcraft_core::{IconRef, Language, PxRect};
use dockcraft_platform::{AppEntry, AppIndex, DesktopBackend};
use egui::{Color32, CornerRadius, FontId, Key, Rect, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};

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
    pub fn show(&mut self, ctx: &egui::Context, backend: &dyn DesktopBackend, icons: &mut IconLoader, dark: bool, monitor: PxRect, ppp: f32, lang: Language) -> Outcome {
        let s = dockcraft_core::i18n::strings(lang);
        let (mx, my, mw, mh) = (monitor.x as f32 / ppp, monitor.y as f32 / ppp, monitor.w as f32 / ppp, monitor.h as f32 / ppp);
        let builder = egui::ViewportBuilder::default()
            .with_title(s.applications.to_owned() + " — DockCraft")
            .with_app_id("dockcraft-launcher")
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_taskbar(false)
            .with_always_on_top()
            .with_window_type(egui::X11WindowType::Normal)
            .with_inner_size([WIDTH, HEIGHT])
            .with_position([mx + (mw - WIDTH) / 2.0, my + (mh - HEIGHT) / 2.0 - 40.0]);

        let mut outcome = Outcome::Keep;
        let mut launcher_hovered = false;
        ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("dockcraft-launcher"), builder, |ui, _class| {
            let ctx = ui.ctx().clone();
            launcher_hovered = ctx.input(|i| i.pointer.hover_pos().is_some());
            if !self.styled {
                #[cfg(target_os = "windows")]
                {
                    let title = s.applications.to_owned() + " — DockCraft";
                    let _ = backend.setup_popup_window_by_title(&title);
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                self.styled = true;
            }

            // Fermeture : Échap, demande du WM, ou perte du focus après l'avoir eu.
            let focused = ctx.input(|i| i.viewport().focused);
            self.had_focus |= focused == Some(true);
            if ctx.input(|i| i.key_pressed(Key::Escape) || i.viewport().close_requested()) || (self.had_focus && focused == Some(false) && self.opened.elapsed().as_millis() > 400) {
                outcome = Outcome::Close;
            }

            let drawn = self.draw(ui, icons, dark, ppp, lang);
            if !matches!(drawn, Outcome::Keep) {
                outcome = drawn;
            }
        });

        if !launcher_hovered && backend.any_pointer_button_down() && self.opened.elapsed().as_millis() > 250 {
            outcome = Outcome::Close;
        }
        outcome
    }

    /// Variante pour l'overlay plein écran de l'hôte layer-shell (couche `overlay`, clavier exclusif) : voile sur toute la
    /// surface, panneau centré. Se ferme sur Échap ou sur un clic en dehors du panneau.
    pub fn show_overlay(&mut self, ctx: &egui::Context, icons: &mut IconLoader, dark: bool, lang: Language, size: Vec2) -> Outcome {
        let ppp = ctx.pixels_per_point();
        let mut ui = crate::surface::root_ui(ctx, size);
        let full = ui.max_rect();
        ui.painter().rect_filled(full, CornerRadius::ZERO, Color32::from_black_alpha(if dark { 110 } else { 70 }));
        let panel = Rect::from_center_size(pos2(full.center().x, full.center().y - 40.0), vec2(WIDTH.min(full.width()), HEIGHT.min(full.height())));

        let mut outcome = Outcome::Keep;
        let clicked_outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !panel.contains(p)));
        if ctx.input(|i| i.key_pressed(Key::Escape)) || (clicked_outside && self.opened.elapsed().as_millis() > 250) {
            outcome = Outcome::Close;
        }
        let mut panel_ui = ui.new_child(egui::UiBuilder::new().max_rect(panel));
        let drawn = self.draw(&mut panel_ui, icons, dark, ppp, lang);
        if !matches!(drawn, Outcome::Keep) {
            outcome = drawn;
        }
        outcome
    }

    /// Contenu du lanceur (recherche, navigation clavier, grille), indépendant de la fenêtre qui l'accueille :
    /// viewport egui sous X11 / Windows, surface secondaire sous l'hôte layer-shell.
    fn draw(&mut self, ui: &mut egui::Ui, icons: &mut IconLoader, dark: bool, ppp: f32, lang: Language) -> Outcome {
        let s = dockcraft_core::i18n::strings(lang);
        let ctx = ui.ctx().clone();
        let mut outcome = Outcome::Keep;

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

        // Navigation clavier.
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
        let enter = ctx.input(|i| i.key_pressed(Key::Enter));

        egui::Frame::NONE.fill(bg).corner_radius(CornerRadius::from(18.0)).stroke(Stroke::new(1.0, border)).inner_margin(egui::Margin::same(18)).show(ui, |ui| {
            ui.visuals_mut().override_text_color = Some(fg);
            let search = ui.add(egui::TextEdit::singleline(&mut self.query).hint_text(s.search_hint).font(FontId::proportional(19.0)).desired_width(f32::INFINITY).margin(egui::Margin::symmetric(10, 8)));
            if self.focus_search || !search.has_focus() {
                search.request_focus();
                self.focus_search = false;
            }
            if search.changed() {
                self.selected = 0;
                self.scroll_to_selected = true;
            }
            ui.add_space(10.0);

            let list = self.filtered();
            if list.is_empty() {
                let available = ui.available_size();
                ui.allocate_ui_with_layout(available, egui::Layout::centered_and_justified(egui::Direction::TopDown), |ui| {
                    ui.label(egui::RichText::new(s.no_apps).color(dim).size(16.0));
                });
                return;
            }
            self.selected = self.selected.min(list.len() - 1);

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
                            let (rect, resp) = ui.allocate_exact_size(vec2(cell_w, ROW_H), Sense::click());
                            let selected = i == self.selected;
                            if selected || resp.hovered() {
                                ui.painter().rect(rect.shrink(3.0), CornerRadius::from(12.0), if selected { accent } else { accent.gamma_multiply(0.5) }, Stroke::NONE, StrokeKind::Inside);
                            }
                            let icon_rect = Rect::from_center_size(pos2(rect.center().x, rect.top() + 14.0 + ICON / 2.0), vec2(ICON, ICON));
                            let icon = IconRef::Named(entry.icon.clone().unwrap_or_else(|| "application-x-executable".into()));
                            match icons.texture(&icon, px) {
                                Some(tex) => {
                                    ui.painter().image(tex, icon_rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                                }
                                None => {
                                    ui.painter().rect_filled(icon_rect.shrink(4.0), CornerRadius::from(12.0), dim.gamma_multiply(0.35));
                                }
                            }
                            let name: String = if entry.name.chars().count() > 26 { entry.name.chars().take(25).collect::<String>() + "…" } else { entry.name.clone() };
                            let galley = ui.painter().layout(name, FontId::proportional(12.5), fg, cell_w - 12.0);
                            ui.painter().galley(pos2(rect.center().x - galley.size().x / 2.0, rect.top() + 14.0 + ICON + 8.0), galley, fg);
                            if resp.clicked() {
                                outcome = Outcome::Launch(Arc::clone(entry));
                            }
                            if resp.hovered() && ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
                                self.selected = i;
                            }
                        }
                    });
                }
            });
            if enter && let Some(e) = list.get(self.selected) {
                outcome = Outcome::Launch(Arc::clone(e));
            }
        });
        outcome
    }
}
