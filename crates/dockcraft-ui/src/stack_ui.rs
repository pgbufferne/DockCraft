//! Fenêtre flottante des Piles (`[[stacks]]`) : affichage en Éventail (`fan`), Grille (`grid`) ou Liste (`list`).

use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use dockcraft_core::{DockPosition, IconRef, Language, config::StackDisplay};
use dockcraft_platform::DesktopBackend;
use egui::{Align2, Color32, CornerRadius, FontId, Key, Margin, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, ViewportBuilder, ViewportId, pos2, vec2};

use crate::icons::IconLoader;

pub enum StackOutcome {
    Keep,
    Close,
    OpenPath(PathBuf),
}

struct StackEntry {
    name: String,
    path: PathBuf,
    native_icon: IconRef,
    fallback_icon: IconRef,
    is_dir: bool,
    modified: SystemTime,
}

pub struct StackPopup {
    folder: PathBuf,
    title: String,
    display: StackDisplay,
    entries: Vec<StackEntry>,
    /// Point d'ancrage reçu à la création (points, repère de l'écran virtuel).
    anchor: Pos2,
    pos: Pos2,
    size: Vec2,
    opened: Instant,
    focus_requested: bool,
    styled: bool,
    lang: Language,
}

impl StackPopup {
    pub fn new(folder: PathBuf, title: String, display: StackDisplay, anchor: Pos2, dock_pos: DockPosition, monitor: Rect, lang: Language) -> Self {
        let entries = read_entries(&folder);
        let size = popup_size(display, entries.len());
        let pos = popup_origin(anchor, size, dock_pos, monitor);
        Self { folder, title, display, entries, anchor, pos, size, opened: Instant::now(), focus_requested: false, styled: false, lang }
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn anchor(&self) -> Pos2 {
        self.anchor
    }

    /// Taille demandée à l'hôte, en points.
    pub fn surface_size(&self) -> Vec2 {
        self.size
    }

    /// Variante pour une surface `xdg_popup` : le compositeur ferme le popup au clic extérieur (`grab`) ; seuls Échap et
    /// le choix d'une entrée sont traités ici.
    pub fn show_hosted(&mut self, ctx: &egui::Context, icons: &mut IconLoader, dark: bool, ppp: f32, size: Vec2) -> StackOutcome {
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            return StackOutcome::Close;
        }
        let mut ui = crate::surface::root_ui(ctx, size);
        match self.draw(&mut ui, icons, dark, ppp) {
            Some(path) => StackOutcome::OpenPath(path),
            None => StackOutcome::Keep,
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, backend: &dyn DesktopBackend, icons: &mut IconLoader, dark: bool, ppp: f32, outside_click: bool) -> StackOutcome {
        let mut outcome = StackOutcome::Keep;
        let mut clicked_inside = false;

        let builder = ViewportBuilder::default()
            .with_title(&self.title)
            .with_app_id("dockcraft-stack")
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_taskbar(false)
            .with_always_on_top()
            .with_window_type(egui::X11WindowType::Utility)
            .with_inner_size(self.size)
            .with_position(self.pos);

        let mut hovered = false;
        ctx.show_viewport_immediate(ViewportId::from_hash_of("dockcraft-stack"), builder, |ui, _class| {
            let vctx = ui.ctx().clone();
            if !self.styled && backend.setup_popup_window_by_title(&self.title).unwrap_or(false) {
                self.styled = true;
            }
            if !self.focus_requested {
                self.focus_requested = true;
                vctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            hovered = vctx.input(|i| i.pointer.hover_pos().is_some());
            if vctx.input(|i| i.pointer.any_pressed()) {
                clicked_inside = true;
            }
            if vctx.input(|i| i.key_pressed(Key::Escape) || i.viewport().close_requested()) {
                outcome = StackOutcome::Close;
            }
            if let Some(path) = self.draw(ui, icons, dark, ppp) {
                outcome = StackOutcome::OpenPath(path);
            }
        });

        if matches!(outcome, StackOutcome::OpenPath(_) | StackOutcome::Close) {
            return outcome;
        }

        if outside_click && !hovered && self.opened.elapsed() > Duration::from_millis(180) {
            return StackOutcome::Close;
        }
        if !clicked_inside && ctx.input(|i| i.pointer.any_pressed()) && self.opened.elapsed() > Duration::from_millis(180) {
            return StackOutcome::Close;
        }

        ctx.request_repaint_after(Duration::from_millis(40));
        outcome
    }

    fn draw(&self, ui: &mut egui::Ui, icons: &mut IconLoader, dark: bool, ppp: f32) -> Option<PathBuf> {
        let (bg, line, hover_bg, fg, sub_fg) = if dark {
            (
                Color32::from_rgba_unmultiplied(28, 30, 36, 238),
                Color32::from_rgba_unmultiplied(255, 255, 255, 32),
                Color32::from_rgba_unmultiplied(255, 255, 255, 24),
                Color32::from_rgb(242, 244, 248),
                Color32::from_rgb(165, 172, 184),
            )
        } else {
            (
                Color32::from_rgba_unmultiplied(248, 249, 252, 242),
                Color32::from_rgba_unmultiplied(0, 0, 0, 28),
                Color32::from_rgba_unmultiplied(0, 0, 0, 16),
                Color32::from_rgb(24, 26, 32),
                Color32::from_rgb(105, 112, 124),
            )
        };

        let panel_rect = ui.max_rect();
        ui.painter().rect(panel_rect, CornerRadius::from(12.0), bg, Stroke::new(1.0, line), StrokeKind::Inside);

        let mut chosen: Option<PathBuf> = None;
        let tex_px = (40.0 * ppp).ceil() as u32;

        egui::Frame::NONE.inner_margin(Margin::same(10)).show(ui, |ui| {
            let s = dockcraft_core::i18n::strings(self.lang);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&self.title).strong().size(13.5).color(fg));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new((s.items_count)(self.entries.len())).size(11.5).color(sub_fg));
                });
            });
            ui.add_space(6.0);

            let footer_h = 34.0;
            let scroll_h = (ui.available_height() - footer_h).max(40.0);
            let (scroll_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), scroll_h), Sense::hover());

            let mut scroll_ui = ui.new_child(egui::UiBuilder::new().max_rect(scroll_rect));
            scroll_ui.set_clip_rect(scroll_rect);
            egui::ScrollArea::vertical().max_height(scroll_h).auto_shrink([false, false]).show(&mut scroll_ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if self.entries.is_empty() {
                    ui.add_space(24.0);
                    ui.centered_and_justified(|ui| {
                        ui.label(egui::RichText::new(s.stack_empty).color(sub_fg));
                    });
                    return;
                }

                match self.display {
                    StackDisplay::Grid => {
                        let cols = 4usize;
                        let cell_w = (ui.available_width() / cols as f32).floor();
                        let cell_h = 78.0;
                        for chunk in self.entries.chunks(cols) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                                for entry in chunk {
                                    let (rect, resp) = ui.allocate_exact_size(vec2(cell_w, cell_h), Sense::click());
                                    if resp.hovered() {
                                        ui.painter().rect_filled(rect.shrink(2.0), CornerRadius::from(8.0), hover_bg);
                                    }
                                    let icon_rect = Rect::from_center_size(pos2(rect.center().x, rect.top() + 26.0), vec2(38.0, 38.0));
                                    draw_entry_icon(ui.painter(), icons, entry, icon_rect, tex_px, fg);

                                    let short = truncate_label(&entry.name, 12);
                                    ui.painter().text(pos2(rect.center().x, rect.bottom() - 14.0), Align2::CENTER_CENTER, short, FontId::proportional(11.0), fg);
                                    if resp.clicked() {
                                        chosen = Some(entry.path.clone());
                                    }
                                }
                            });
                        }
                    }
                    StackDisplay::List | StackDisplay::Fan => {
                        let is_fan = self.display == StackDisplay::Fan;
                        let max_items = if is_fan { 8 } else { self.entries.len() };
                        let row_h = if is_fan { 40.0 } else { 30.0 };
                        let icon_sz = if is_fan { 32.0 } else { 20.0 };
                        let text_x = if is_fan { 46.0 } else { 38.0 };
                        for entry in self.entries.iter().take(max_items) {
                            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click());
                            if resp.hovered() {
                                ui.painter().rect_filled(rect, CornerRadius::from(7.0), hover_bg);
                            }
                            let icon_rect = Rect::from_center_size(pos2(rect.left() + icon_sz / 2.0 + 6.0, rect.center().y), vec2(icon_sz, icon_sz));
                            draw_entry_icon(ui.painter(), icons, entry, icon_rect, tex_px, fg);

                            let short = truncate_label(&entry.name, 32);
                            ui.painter().text(pos2(rect.left() + text_x, rect.center().y), Align2::LEFT_CENTER, short, FontId::proportional(12.5), fg);
                            if resp.clicked() {
                                chosen = Some(entry.path.clone());
                            }
                        }
                    }
                }
            });

            ui.add_space(4.0);

            let (btn_rect, btn_resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
            ui.painter().rect_filled(btn_rect, CornerRadius::from(7.0), hover_bg);
            let footer_label = if self.display == StackDisplay::Fan && self.entries.len() > 8 { (s.view_items_in_fm)(self.entries.len()) } else { s.menu_open_fm.to_owned() };

            ui.painter().text(btn_rect.center(), Align2::CENTER_CENTER, footer_label, FontId::proportional(12.0), fg);
            if btn_resp.clicked() {
                chosen = Some(self.folder.clone());
            }
        });
        chosen
    }
}
fn draw_entry_icon(painter: &egui::Painter, icons: &mut IconLoader, entry: &StackEntry, rect: Rect, tex_px: u32, fg: Color32) {
    let tex = icons.texture(&entry.native_icon, tex_px).or_else(|| icons.texture(&entry.fallback_icon, tex_px));
    if let Some(tex) = tex {
        painter.image(tex, rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    } else {
        let fill = if entry.is_dir { Color32::from_rgb(76, 154, 245) } else { Color32::from_rgb(130, 140, 158) };
        painter.rect_filled(rect.shrink(3.0), CornerRadius::from(6.0), fill);
        let tag = if entry.is_dir { "D" } else { "F" };
        painter.text(rect.center(), Align2::CENTER_CENTER, tag, FontId::proportional(rect.width() * 0.42), fg);
    }
}
fn truncate_label(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars { s.to_owned() } else { s.chars().take(max_chars.saturating_sub(1)).collect::<String>() + "…" }
}
fn strip_shortcut_ext(name: &str) -> String {
    name.strip_suffix(".lnk").or_else(|| name.strip_suffix(".desktop")).unwrap_or(name).to_owned()
}
fn read_entries(folder: &Path) -> Vec<StackEntry> {
    let Ok(rd) = fs::read_dir(folder) else { return Vec::new() };
    let mut out: Vec<StackEntry> = rd
        .flatten()
        .filter_map(|e| {
            let raw_name = e.file_name().to_string_lossy().into_owned();
            if raw_name.starts_with('.') || raw_name.eq_ignore_ascii_case("desktop.ini") {
                return None;
            }
            let path = e.path();
            let link_meta = fs::symlink_metadata(&path).ok()?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if link_meta.file_attributes() & (0x2 | 0x4) != 0 {
                    return None;
                }
            }
            #[cfg(not(windows))]
            let _ = link_meta; // Windows seul lit les attributs « caché » / « système »
            let meta = fs::metadata(&path).ok()?;
            let is_dir = meta.is_dir();
            let modified = meta.modified().ok().unwrap_or(SystemTime::UNIX_EPOCH);
            let fallback_icon = IconRef::Named(icon_name_for(&path, is_dir).to_owned());
            #[cfg(windows)]
            let native_icon = IconRef::Named(path.to_string_lossy().into_owned());
            #[cfg(not(windows))]
            let native_icon = fallback_icon.clone();
            let name = strip_shortcut_ext(&raw_name);
            Some(StackEntry { name, path, native_icon, fallback_icon, is_dir, modified })
        })
        .collect();
    out.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}
fn icon_name_for(path: &Path, is_dir: bool) -> &'static str {
    if is_dir {
        return "folder";
    }
    match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" => "image-x-generic",
        "mp3" | "wav" | "ogg" | "flac" | "m4a" => "audio-x-generic",
        "mp4" | "mkv" | "webm" | "avi" | "mov" => "video-x-generic",
        "pdf" => "application-pdf",
        "zip" | "tar" | "gz" | "xz" | "7z" | "rar" | "deb" => "application-x-archive",
        "exe" | "msi" | "lnk" | "desktop" | "appimage" | "sh" => "application-x-executable",
        _ => "text-x-generic",
    }
}
fn popup_size(display: StackDisplay, count: usize) -> Vec2 {
    if count == 0 {
        return vec2(260.0, 130.0);
    }
    match display {
        StackDisplay::Grid => {
            let rows = count.div_ceil(4).clamp(1, 4) as f32;
            vec2(340.0, 96.0 + rows * 82.0)
        }
        StackDisplay::Fan => {
            let rows = count.clamp(1, 8) as f32;
            vec2(270.0, 84.0 + rows * 40.0)
        }
        StackDisplay::List => {
            let rows = count.clamp(1, 10) as f32;
            vec2(280.0, 84.0 + rows * 30.0)
        }
    }
}

fn popup_origin(anchor: Pos2, size: Vec2, dock_pos: DockPosition, monitor: Rect) -> Pos2 {
    let raw = match dock_pos {
        DockPosition::Top => pos2(anchor.x - size.x / 2.0, anchor.y + 8.0),
        DockPosition::Bottom => pos2(anchor.x - size.x / 2.0, anchor.y - size.y - 8.0),
        DockPosition::Left => pos2(anchor.x + 8.0, anchor.y - size.y / 2.0),
        DockPosition::Right => pos2(anchor.x - size.x - 8.0, anchor.y - size.y / 2.0),
    };
    pos2(raw.x.clamp(monitor.left() + 8.0, (monitor.right() - size.x - 8.0).max(monitor.left() + 8.0)), raw.y.clamp(monitor.top() + 8.0, (monitor.bottom() - size.y - 8.0).max(monitor.top() + 8.0)))
}
