//! Menus contextuels en cascade.
//!
//! Chaque panneau (menu racine, sous-menu, sous-sous-menu) est sa propre petite fenêtre egui
//! (`show_viewport_immediate`) : la fenêtre du Dock est trop basse pour héberger un menu, qui serait rogné.
//! Comme ce sont de vraies fenêtres du serveur d'affichage, un clic dans un menu ne traverse jamais vers une
//! fenêtre située derrière — aucune manipulation de la région d'entrée du Dock n'est nécessaire.
//!
//! Les menus sont décrits par des *données* ([`MenuItem`]), construites à l'ouverture (cf. `menu_builders`) :
//! c'est ce qui permet de réutiliser le menu global sous « DockCraft ▸ » dans chaque menu d'icône, et de tester
//! le contenu de chaque menu sans interface graphique.

use std::{
    collections::HashSet,
    path::PathBuf,
    time::{Duration, Instant},
};

use dockcraft_core::{DockPosition, IconRef, WindowId, config::StackDisplay};
use egui::{Align2, Color32, CornerRadius, FontId, Key, Margin, Painter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, ViewportBuilder, ViewportId, pos2, vec2};

use crate::{
    icons::IconLoader,
    settings_ui::{Colors, colors},
};

// ───────────────────────────── modèle ─────────────────────────────

/// Ce que déclenche une entrée : exécuté par l'application, jamais par le menu lui-même.
#[derive(Debug, Clone, PartialEq)]
pub enum MenuCommand {
    // Menu global du Dock
    ToggleMagnification,
    ToggleAutoHide,
    SetPosition(DockPosition),
    ToggleMinimizeToApp,
    OpenPrefs,
    ReloadConfig,
    AddStack,
    Quit,
    // Bouton « Applications »
    OpenLauncher,
    RefreshApps,
    LaunchApp(String),
    // Icône d'application
    ActivateWindow(WindowId),
    LaunchAction {
        app_id: String,
        action: String,
    },
    SetPinned {
        app_id: String,
        pinned: bool,
    },
    MinimizeWindows(Vec<WindowId>),
    CloseWindows(Vec<WindowId>),
    // Zone 3
    CloseWindow(WindowId),
    OpenFolder(PathBuf),
    SetStackDisplay {
        key: String,
        display: StackDisplay,
    },
    /// Clé de l'élément (`stack:<chemin>`), telle que construite par le modèle.
    RemoveStack(String),
    OpenTrash,
    EmptyTrash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    None,
    /// Coche `✓` quand `true` (la colonne reste réservée sinon : tous les libellés restent alignés).
    Check(bool),
    Radio(bool),
    /// Fenêtre réduite : petit pictogramme discret.
    Minimized,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MenuItem {
    Command { label: String, command: MenuCommand, mark: Mark, icon: Option<IconRef>, enabled: bool },
    Submenu { label: String, items: Vec<MenuItem>, icon: Option<IconRef>, enabled: bool },
    Separator,
    DoubleSeparator,
}

impl MenuItem {
    pub fn cmd(label: impl Into<String>, command: MenuCommand) -> Self {
        Self::Command { label: label.into(), command, mark: Mark::None, icon: None, enabled: true }
    }
    pub fn submenu(label: impl Into<String>, items: Vec<MenuItem>) -> Self {
        Self::Submenu { label: label.into(), items, icon: None, enabled: true }
    }
    pub fn checked(self, on: bool) -> Self {
        self.marked(Mark::Check(on))
    }
    pub fn radio(self, on: bool) -> Self {
        self.marked(Mark::Radio(on))
    }
    pub fn marked(mut self, m: Mark) -> Self {
        if let Self::Command { mark, .. } = &mut self {
            *mark = m;
        }
        self
    }
    pub fn with_icon(mut self, i: IconRef) -> Self {
        match &mut self {
            Self::Command { icon, .. } | Self::Submenu { icon, .. } => *icon = Some(i),
            _ => {}
        }
        self
    }
    pub fn disabled(mut self) -> Self {
        match &mut self {
            Self::Command { enabled, .. } | Self::Submenu { enabled, .. } => *enabled = false,
            _ => {}
        }
        self
    }
    pub fn label(&self) -> Option<&str> {
        match self {
            Self::Command { label, .. } | Self::Submenu { label, .. } => Some(label),
            _ => None,
        }
    }
    fn has_icon(&self) -> bool {
        matches!(self, Self::Command { icon: Some(_), .. } | Self::Submenu { icon: Some(_), .. })
    }
    fn height(&self) -> f32 {
        match self {
            Self::Separator => SEP_H,
            Self::DoubleSeparator => DSEP_H,
            _ if self.has_icon() => ICON_ROW_H,
            _ => ROW_H,
        }
    }
}

// ───────────────────────────── géométrie (pure) ─────────────────────────────

const ROW_H: f32 = 28.0;
const ICON_ROW_H: f32 = 30.0;
const SEP_H: f32 = 11.0;
const DSEP_H: f32 = 14.0;
const PAD: f32 = 6.0;
const MAX_H: f32 = 460.0;
const MIN_W: f32 = 240.0;
const MAX_W: f32 = 420.0;
const ICON: f32 = 20.0;

/// Taille d'un panneau : largeur selon le libellé le plus long, hauteur plafonnée (défilement au-delà).
pub fn panel_size(items: &[MenuItem]) -> Vec2 {
    // +2 px : sans cette marge, l'arrondi du cadre fait apparaître une barre de défilement inutile.
    let h = PAD * 2.0 + 2.0 + items.iter().map(MenuItem::height).sum::<f32>();
    let longest = items.iter().filter_map(MenuItem::label).map(|l| l.chars().count()).max().unwrap_or(0) as f32;
    let icons = if items.iter().any(MenuItem::has_icon) { 12.0 } else { 0.0 };
    vec2((longest * 6.2 + 64.0 + icons).clamp(MIN_W, MAX_W), h.min(MAX_H))
}

fn clamp_into(p: Pos2, size: Vec2, monitor: Rect) -> Pos2 {
    let m = monitor.shrink(4.0);
    pos2(p.x.clamp(m.left(), (m.right() - size.x).max(m.left())), p.y.clamp(m.top(), (m.bottom() - size.y).max(m.top())))
}

/// Menu racine : du côté de l'écran où il y a de la place (au-dessus d'un Dock en bas, à droite d'un Dock à
/// gauche…). `anchor` est un point du bord extérieur du Dock.
pub fn root_origin(anchor: Pos2, edge: DockPosition, size: Vec2, monitor: Rect) -> Pos2 {
    let p = match edge {
        DockPosition::Top => pos2(anchor.x - size.x / 2.0, anchor.y + 12.0),
        DockPosition::Bottom => pos2(anchor.x - size.x / 2.0, anchor.y - size.y - 12.0),
        DockPosition::Left => pos2(anchor.x + 12.0, anchor.y - size.y / 2.0),
        DockPosition::Right => pos2(anchor.x - size.x - 12.0, anchor.y - size.y / 2.0),
    };
    clamp_into(p, size, monitor)
}

/// Sous-menu : accolé au bord droit du parent (à gauche s'il n'y a pas la place), première entrée alignée sur la
/// ligne qui l'ouvre, remonté si le bas dépasse de l'écran.
pub fn flyout_origin(parent_pos: Pos2, parent_size: Vec2, row_top: f32, size: Vec2, monitor: Rect) -> Pos2 {
    let m = monitor.shrink(4.0);
    let right_x = parent_pos.x + parent_size.x - 4.0;
    let x = if right_x + size.x <= m.right() { right_x } else { (parent_pos.x - size.x + 4.0).max(m.left()) };
    let y = (parent_pos.y + row_top - PAD).min(m.bottom() - size.y).max(m.top());
    pos2(x, y)
}

/// Zone disponible pour les panneaux : l'écran **moins la bande du Dock**, pour que ni le menu ni ses
/// sous-menus ne recouvrent les icônes.
pub fn bounds_for(anchor: Pos2, edge: DockPosition, monitor: Rect) -> Rect {
    let margin = 8.0;
    match edge {
        DockPosition::Top => Rect::from_min_max(pos2(monitor.min.x, (anchor.y + margin).min(monitor.max.y - 120.0)), monitor.max),
        DockPosition::Bottom => Rect::from_min_max(monitor.min, pos2(monitor.max.x, (anchor.y - margin).max(monitor.min.y + 120.0))),
        DockPosition::Left => Rect::from_min_max(pos2((anchor.x + margin).min(monitor.max.x - 240.0), monitor.min.y), monitor.max),
        DockPosition::Right => Rect::from_min_max(monitor.min, pos2((anchor.x - margin).max(monitor.min.x + 240.0), monitor.max.y)),
    }
}

// ───────────────────────────── session ─────────────────────────────

#[derive(Default)]
pub struct MenuOutcome {
    pub close: bool,
    pub command: Option<MenuCommand>,
}

struct Panel {
    /// Indices menant du menu racine à la liste affichée.
    path: Vec<usize>,
    pos: Pos2,
    size: Vec2,
    /// Ligne du parent qui a ouvert ce panneau.
    via_row: Option<usize>,
}

pub struct MenuSession {
    root: Vec<MenuItem>,
    /// Point d'ancrage reçu à la création (bord extérieur du Dock, points, repère de l'écran virtuel).
    anchor: Pos2,
    /// Sous-menus dépliés (hôte layer-shell : un `xdg_popup` ne peut pas en porter d'autres, les sous-menus se déplient en place).
    expanded: HashSet<Vec<usize>>,
    monitor: Rect,
    panels: Vec<Panel>,
    opened: Instant,
    had_focus: bool,
    last_focus: Instant,
}

fn items_at<'a>(root: &'a [MenuItem], path: &[usize]) -> &'a [MenuItem] {
    let mut cur = root;
    for &i in path {
        match cur.get(i) {
            Some(MenuItem::Submenu { items, .. }) => cur = items,
            _ => return &[],
        }
    }
    cur
}

impl MenuSession {
    /// `anchor` : point du bord extérieur du Dock, en points, repère de l'écran virtuel.
    pub fn new(root: Vec<MenuItem>, anchor: Pos2, edge: DockPosition, monitor: Rect) -> Self {
        let monitor = bounds_for(anchor, edge, monitor);
        let size = panel_size(&root);
        let pos = root_origin(anchor, edge, size, monitor);
        let now = Instant::now();
        Self { root, anchor, expanded: HashSet::new(), monitor, panels: vec![Panel { path: Vec::new(), pos, size, via_row: None }], opened: now, had_focus: false, last_focus: now }
    }

    /// Point d'ancrage du menu (points, repère de l'écran virtuel).
    pub fn anchor(&self) -> Pos2 {
        self.anchor
    }

    /// Taille du panneau racine, en points : celle de la surface demandée à l'hôte.
    pub fn size(&self) -> Vec2 {
        self.panels[0].size
    }

    /// Variante pour une surface `xdg_popup` : un seul panneau remplit la surface, les sous-menus se déplient en place
    /// (clic sur la ligne). La fermeture (clic extérieur, perte du focus) est à la charge du compositeur (`grab`) ;
    /// seuls Échap et le choix d'une commande ferment ici.
    pub fn show_hosted(&mut self, ctx: &egui::Context, icons: &mut IconLoader, dark: bool, size: Vec2) -> MenuOutcome {
        let mut outcome = MenuOutcome::default();
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            outcome.close = true;
            return outcome;
        }
        let c = colors(dark);
        let ppp = ctx.pixels_per_point();
        let mut rows = Vec::new();
        flatten(&self.root, &mut Vec::new(), &self.expanded, &mut rows);
        let mut toggled: Option<Vec<usize>> = None;

        let mut ui = crate::surface::root_ui(ctx, size);
        ui.painter().rect(ui.max_rect(), CornerRadius::from(10.0), c.card, Stroke::new(1.0, c.line), StrokeKind::Inside);
        egui::Frame::NONE.inner_margin(Margin::same(PAD as i8)).show(&mut ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                for (depth, path, item) in &rows {
                    match item {
                        MenuItem::Separator => draw_separator(ui, &c, false),
                        MenuItem::DoubleSeparator => draw_separator(ui, &c, true),
                        MenuItem::Command { label, command, mark, icon, enabled } => {
                            let resp = indented(ui, *depth, |ui| draw_row(ui, &c, icons, ppp, label, *mark, icon.as_ref(), *enabled, false, false));
                            if *enabled && resp.clicked() {
                                outcome.command = Some(command.clone());
                                outcome.close = true;
                            }
                        }
                        MenuItem::Submenu { label, icon, enabled, .. } => {
                            let open = self.expanded.contains(path);
                            let resp = indented(ui, *depth, |ui| draw_row(ui, &c, icons, ppp, label, Mark::None, icon.as_ref(), *enabled, true, open));
                            if *enabled && resp.clicked() {
                                toggled = Some(path.clone());
                            }
                        }
                    }
                }
            });
        });
        if let Some(path) = toggled
            && !self.expanded.remove(&path)
        {
            self.expanded.insert(path);
        }
        outcome
    }

    /// À appeler à chaque image tant que le menu doit rester ouvert ; ne plus l'appeler le ferme.
    pub fn show(&mut self, ctx: &egui::Context, icons: &mut IconLoader, dark: bool, outside_click: bool) -> MenuOutcome {
        let c = colors(dark);
        let ppp = ctx.pixels_per_point();
        let n = self.panels.len();
        let mut hovers: Vec<Option<(usize, Rect)>> = vec![None; n];
        let mut clicked_submenu: Option<(usize, usize, Rect)> = None;
        let mut outcome = MenuOutcome::default();
        let mut focused_any = false;
        let mut hovered_any = false;
        for k in 0..n {
            let panel = &self.panels[k];
            let items = items_at(&self.root, &panel.path);
            let open_row = self.panels.get(k + 1).and_then(|p| p.via_row);
            let builder = ViewportBuilder::default()
                .with_title(format!("DockCraft menu {k}"))
                .with_app_id("dockcraft-menu")
                .with_decorations(false)
                .with_transparent(true)
                .with_resizable(false)
                .with_taskbar(false)
                .with_always_on_top()
                .with_window_type(egui::X11WindowType::PopupMenu)
                .with_inner_size(panel.size)
                .with_position(panel.pos);

            ctx.show_viewport_immediate(ViewportId::from_hash_of(("dockcraft-menu", &panel.path)), builder, |ui, _class| {
                let vctx = ui.ctx().clone();
                focused_any |= vctx.input(|i| i.viewport().focused) == Some(true);
                hovered_any |= vctx.input(|i| i.pointer.hover_pos().is_some());

                if vctx.input(|i| i.key_pressed(Key::Escape) || i.viewport().close_requested()) {
                    outcome.close = true;
                }
                let r = draw_panel(ui, items, open_row, &c, icons, ppp);
                hovers[k] = r.hovered;
                if let Some((i, rect)) = r.clicked {
                    match &items[i] {
                        MenuItem::Command { command, .. } => {
                            outcome.command = Some(command.clone());
                            outcome.close = true;
                        }
                        MenuItem::Submenu { .. } => clicked_submenu = Some((k, i, rect)),
                        _ => {}
                    }
                }
            });
        }
        // Fermeture : Échap, action choisie, clic hors des panneaux, ou perte du focus.
        let now = Instant::now();
        if outside_click && !hovered_any && self.opened.elapsed() > Duration::from_millis(150) {
            outcome.close = true;
        }
        if focused_any {
            self.had_focus = true;
            self.last_focus = now;
        } else if self.had_focus && now.duration_since(self.last_focus) > Duration::from_millis(50) && self.opened.elapsed() > Duration::from_millis(300) {
            outcome.close = true;
        }
        if outcome.close {
            return outcome;
        }
        // Réveille l'UI régulièrement tant qu'un menu est ouvert pour capter les clics extérieurs.
        ctx.request_repaint_after(Duration::from_millis(30));

        // Fermeture : Échap, action choisie, ou perte du focus par *tous* les panneaux (après l'avoir eu).
        let now = Instant::now();
        if focused_any {
            self.had_focus = true;
            self.last_focus = now;
        } else if self.had_focus && now.duration_since(self.last_focus) > Duration::from_millis(50) && self.opened.elapsed() > Duration::from_millis(300) {
            outcome.close = true;
        }
        if outcome.close {
            return outcome;
        }

        // Survol (ou clic) d'une ligne : ouvre son sous-menu, ou referme ceux qui sont plus profonds.
        let target = clicked_submenu.or_else(|| hovers.iter().enumerate().find_map(|(k, h)| h.map(|(row, rect)| (k, row, rect))));
        if let Some((k, row, rect)) = target {
            let items = items_at(&self.root, &self.panels[k].path);
            let child = match items.get(row) {
                Some(MenuItem::Submenu { items: sub, enabled: true, .. }) => Some(sub.as_slice()),
                _ => None,
            };
            let current = self.panels.get(k + 1).and_then(|p| p.via_row);
            match child {
                Some(sub) if current != Some(row) => {
                    let mut path = self.panels[k].path.clone();
                    path.push(row);
                    let size = panel_size(sub);
                    let parent = &self.panels[k];
                    let pos = flyout_origin(parent.pos, parent.size, rect.min.y, size, self.monitor);
                    self.panels.truncate(k + 1);
                    self.panels.push(Panel { path, pos, size, via_row: Some(row) });
                    ctx.request_repaint();
                }
                None if self.panels.len() > k + 1 => {
                    self.panels.truncate(k + 1);
                    ctx.request_repaint();
                }
                _ => {}
            }
        }
        outcome
    }
}

// ───────────────────────────── dessin d'un panneau ─────────────────────────────

/// Une ligne du menu aplati : profondeur, chemin depuis la racine, entrée.
type FlatRow<'a> = (usize, Vec<usize>, &'a MenuItem);

/// Aplatit le menu en ne gardant que les sous-menus dépliés (`expanded` : chemins des lignes ouvertes).
fn flatten<'a>(items: &'a [MenuItem], path: &mut Vec<usize>, expanded: &HashSet<Vec<usize>>, out: &mut Vec<FlatRow<'a>>) {
    for (i, item) in items.iter().enumerate() {
        path.push(i);
        out.push((path.len() - 1, path.clone(), item));
        if let MenuItem::Submenu { items: sub, enabled: true, .. } = item
            && expanded.contains(path)
        {
            flatten(sub, path, expanded, out);
        }
        path.pop();
    }
}

/// Décale une ligne vers la droite selon sa profondeur (sous-menus dépliés).
fn indented<R>(ui: &mut Ui, depth: usize, add: impl FnOnce(&mut Ui) -> R) -> R {
    if depth == 0 {
        return add(ui);
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(14.0 * depth as f32);
        add(ui)
    })
    .inner
}

struct PanelResult {
    hovered: Option<(usize, Rect)>,
    clicked: Option<(usize, Rect)>,
}

fn draw_panel(ui: &mut Ui, items: &[MenuItem], open_row: Option<usize>, c: &Colors, icons: &mut IconLoader, ppp: f32) -> PanelResult {
    let mut res = PanelResult { hovered: None, clicked: None };
    // Peint le fond arrondi sur exactement le rectangle du viewport (sans jamais dépasser en bas)
    let panel_rect = ui.max_rect();
    ui.painter().rect(panel_rect, CornerRadius::from(10.0), c.card, Stroke::new(1.0, c.line), StrokeKind::Inside);

    egui::Frame::NONE.inner_margin(Margin::same(PAD as i8)).show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
            for (i, item) in items.iter().enumerate() {
                let (resp, enabled) = match item {
                    MenuItem::Separator => {
                        draw_separator(ui, c, false);
                        continue;
                    }
                    MenuItem::DoubleSeparator => {
                        draw_separator(ui, c, true);
                        continue;
                    }
                    MenuItem::Command { label, mark, icon, enabled, .. } => (draw_row(ui, c, icons, ppp, label, *mark, icon.as_ref(), *enabled, false, false), *enabled),
                    MenuItem::Submenu { label, icon, enabled, .. } => (draw_row(ui, c, icons, ppp, label, Mark::None, icon.as_ref(), *enabled, true, open_row == Some(i)), *enabled),
                };
                if enabled && resp.hovered() {
                    res.hovered = Some((i, resp.rect));
                }
                if enabled && resp.clicked() {
                    res.clicked = Some((i, resp.rect));
                }
            }
        });
    });
    res
}

/// Une ligne : colonne de coches/icônes à gauche, **une seule colonne de texte**, chevron à droite.
#[allow(clippy::too_many_arguments)]
fn draw_row(ui: &mut Ui, c: &Colors, icons: &mut IconLoader, ppp: f32, label: &str, mark: Mark, icon: Option<&IconRef>, enabled: bool, submenu: bool, forced_hot: bool) -> egui::Response {
    let h = if icon.is_some() { ICON_ROW_H } else { ROW_H };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), if enabled { Sense::click() } else { Sense::hover() });
    let hot = enabled && (resp.hovered() || forced_hot);
    let mid = rect.center().y;
    let fg = if !enabled {
        c.dim.gamma_multiply(0.75)
    } else if hot {
        Color32::WHITE
    } else {
        c.text
    };
    let text_x = rect.left() + if icon.is_some() { 38.0 } else { 28.0 };

    if let Some(icon) = icon {
        // Les icônes ne sont chargées que pour les lignes réellement visibles (défilement).
        if ui.is_rect_visible(rect) {
            let icon_rect = Rect::from_center_size(pos2(rect.left() + 20.0, mid), vec2(ICON, ICON));
            match icons.texture(icon, (ICON * ppp).ceil() as u32) {
                Some(tex) => {
                    ui.painter().image(tex, icon_rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                }
                None => {
                    ui.painter().rect_filled(icon_rect.shrink(2.0), CornerRadius::from(5.0), c.dim.gamma_multiply(0.35));
                }
            }
        }
    }

    let p = ui.painter();
    if hot {
        p.rect_filled(rect, CornerRadius::from(6.0), c.accent);
    }
    match mark {
        Mark::Check(true) => paint_check(p, pos2(rect.left() + 15.0, mid), fg),
        Mark::Radio(true) => {
            p.circle_filled(pos2(rect.left() + 15.0, mid), 3.2, fg);
        }
        Mark::Minimized => {
            p.rect_stroke(Rect::from_center_size(pos2(rect.left() + 15.0, mid), vec2(9.0, 7.0)), CornerRadius::from(1.5), Stroke::new(1.3, fg.gamma_multiply(0.7)), StrokeKind::Inside);
        }
        _ => {}
    }
    p.text(pos2(text_x, mid), Align2::LEFT_CENTER, label, FontId::proportional(13.5), fg);
    if submenu {
        let x = rect.right() - 14.0;
        let pts = vec![pos2(x - 2.5, mid - 4.0), pos2(x + 2.5, mid), pos2(x - 2.5, mid + 4.0)];
        p.add(Shape::line(pts, Stroke::new(1.6, fg)));
    }
    resp
}

fn paint_check(p: &Painter, c: Pos2, color: Color32) {
    p.add(Shape::line(vec![c + vec2(-4.5, 0.5), c + vec2(-1.5, 3.8), c + vec2(4.5, -3.8)], Stroke::new(1.8, color)));
}

fn draw_separator(ui: &mut Ui, c: &Colors, double: bool) {
    let h = if double { DSEP_H } else { SEP_H };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let (x0, x1, y) = (rect.left() + 6.0, rect.right() - 6.0, rect.center().y);
    let s = Stroke::new(1.0, c.line);
    if double {
        ui.painter().line_segment([pos2(x0, y - 2.0), pos2(x1, y - 2.0)], s);
        ui.painter().line_segment([pos2(x0, y + 2.0), pos2(x1, y + 2.0)], s);
    } else {
        ui.painter().line_segment([pos2(x0, y), pos2(x1, y)], s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONITOR: Rect = Rect { min: pos2(0.0, 0.0), max: pos2(1280.0, 800.0) };

    fn cmd(l: &str) -> MenuItem {
        MenuItem::cmd(l, MenuCommand::Quit)
    }

    #[test]
    fn root_menu_opens_above_a_bottom_dock_and_stays_on_screen() {
        let size = vec2(280.0, 220.0);
        let p = root_origin(pos2(640.0, 722.0), DockPosition::Bottom, size, MONITOR);
        assert_eq!(p.x, 500.0);
        assert!(p.y + size.y <= 722.0 - 12.0 + f32::EPSILON, "au-dessus du Dock");
        assert_eq!(root_origin(pos2(10.0, 722.0), DockPosition::Bottom, size, MONITOR).x, 4.0, "ramené dans l'écran");
        let left = root_origin(pos2(78.0, 400.0), DockPosition::Left, size, MONITOR);
        assert_eq!((left.x, left.y), (90.0, 290.0));
        let right = root_origin(pos2(1202.0, 400.0), DockPosition::Right, size, MONITOR);
        assert_eq!(right.x, 1202.0 - 280.0 - 12.0);
    }

    #[test]
    fn flyout_goes_right_flips_left_near_the_edge_and_is_lifted_when_too_low() {
        let (ppos, psize, size) = (pos2(500.0, 300.0), vec2(280.0, 220.0), vec2(260.0, 150.0));
        let f = flyout_origin(ppos, psize, 56.0, size, MONITOR);
        assert_eq!((f.x, f.y), (776.0, 300.0 + 56.0 - PAD), "à droite, aligné sur la ligne");
        let near_edge = flyout_origin(pos2(1000.0, 300.0), psize, 56.0, size, MONITOR);
        assert_eq!(near_edge.x, 1000.0 - 260.0 + 4.0, "pas de place à droite : à gauche du parent");
        let low = flyout_origin(pos2(500.0, 600.0), psize, 150.0, vec2(260.0, 300.0), MONITOR);
        assert_eq!(low.y, 800.0 - 4.0 - 300.0, "remonté pour rester dans l'écran");
    }

    #[test]
    fn menus_never_cover_the_dock() {
        // Dock en bas : tout panneau (menu ou sous-menu) reste au-dessus de son bord extérieur.
        let anchor = pos2(640.0, 722.0);
        let b = bounds_for(anchor, DockPosition::Bottom, MONITOR);
        let root = root_origin(anchor, DockPosition::Bottom, vec2(280.0, 300.0), b);
        assert!(root.y + 300.0 <= 722.0 - 8.0);
        let fly = flyout_origin(root, vec2(280.0, 300.0), 250.0, vec2(240.0, 400.0), b);
        assert!(fly.y + 400.0 <= 722.0 - 8.0 + f32::EPSILON, "le sous-menu est remonté au lieu de recouvrir le Dock : {fly:?}");
        // Dock à gauche : tout reste à droite de lui ; à droite : tout reste à gauche.
        assert!(bounds_for(pos2(78.0, 400.0), DockPosition::Left, MONITOR).left() >= 78.0 + 8.0);
        assert!(bounds_for(pos2(1202.0, 400.0), DockPosition::Right, MONITOR).right() <= 1202.0 - 8.0);
    }

    #[test]
    fn panel_size_grows_with_content_and_is_capped() {
        let small = panel_size(&[cmd("OK")]);
        assert_eq!(small.x, MIN_W);
        let long = panel_size(&[cmd(&"x".repeat(80))]);
        assert_eq!(long.x, MAX_W);
        let many: Vec<_> = (0..60).map(|i| cmd(&i.to_string())).collect();
        assert_eq!(panel_size(&many).y, MAX_H, "au-delà : défilement");
        let h = panel_size(&[cmd("a"), MenuItem::Separator, cmd("b")]).y;
        assert_eq!(h, PAD * 2.0 + 2.0 + ROW_H * 2.0 + SEP_H);
    }

    #[test]
    fn hosted_menu_unfolds_submenus_in_place() {
        let root = vec![cmd("a"), MenuItem::submenu("S", vec![cmd("b"), MenuItem::submenu("T", vec![cmd("c")])]), cmd("d")];
        let rows = |expanded: &HashSet<Vec<usize>>| {
            let mut out = Vec::new();
            flatten(&root, &mut Vec::new(), expanded, &mut out);
            out.into_iter().map(|(depth, path, _)| (depth, path)).collect::<Vec<_>>()
        };
        assert_eq!(rows(&HashSet::new()), vec![(0, vec![0]), (0, vec![1]), (0, vec![2])], "tout est replié");
        assert_eq!(rows(&HashSet::from([vec![1]])), vec![(0, vec![0]), (0, vec![1]), (1, vec![1, 0]), (1, vec![1, 1]), (0, vec![2])]);
        // « T » n'apparaît que si « S » est ouvert : un chemin déplié sans parent ouvert ne montre rien.
        assert_eq!(rows(&HashSet::from([vec![1, 1]])).len(), 3);
        assert_eq!(rows(&HashSet::from([vec![1], vec![1, 1]])).iter().map(|(depth, _)| *depth).max(), Some(2));
    }

    #[test]
    fn hosted_menu_keeps_a_disabled_submenu_folded() {
        let root = vec![MenuItem::submenu("S", vec![cmd("b")]).disabled()];
        let mut out = Vec::new();
        flatten(&root, &mut Vec::new(), &HashSet::from([vec![0]]), &mut out);
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn items_are_found_by_path() {
        let root = vec![cmd("a"), MenuItem::submenu("S", vec![cmd("b"), MenuItem::submenu("T", vec![cmd("c")])])];
        assert_eq!(items_at(&root, &[]).len(), 2);
        assert_eq!(items_at(&root, &[1])[0].label(), Some("b"));
        assert_eq!(items_at(&root, &[1, 1])[0].label(), Some("c"));
        assert!(items_at(&root, &[0]).is_empty(), "une commande n'a pas de sous-liste");
    }
}
