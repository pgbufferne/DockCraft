//! Racine d'interface d'une surface pilotée par un hôte externe (layer-shell Wayland).

use egui::{Context, Id, LayerId, Pos2, Rect, Ui, UiBuilder, Vec2};

/// L'hôte exécute déjà `Context::run_ui` : sa racine est empruntée (`Context::root_ui` y paniquerait). On bâtit donc
/// la nôtre, sur la couche de fond, à la taille de la surface (points egui, origine en haut à gauche).
pub(crate) fn root_ui(ctx: &Context, size_points: Vec2) -> Ui {
    Ui::new(ctx.clone(), Id::unique("dockcraft-surface-root"), UiBuilder::new().layer_id(LayerId::background()).max_rect(Rect::from_min_size(Pos2::ZERO, size_points)))
}
