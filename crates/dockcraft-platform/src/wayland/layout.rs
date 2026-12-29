//! Géométrie pure (sans Wayland) : surface layer-shell ancrée sur UN bord, centrée sur l'axe
//! perpendiculaire par le compositeur. Coordonnées logiques sauf mention « physique ».

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
}

/// Rectangle physique → logique. `scale` peut être fractionnaire (1.25, 1.5…) : chaque coordonnée est
/// arrondie au pixel logique le plus proche (cohérent avec `wp_viewport`, qui est en entiers logiques).
pub fn to_logical(r: Rect, scale: f32) -> Rect {
    let s = scale.max(1.0);
    let f = |v: i32| (v as f32 / s).round() as i32;
    Rect::new(f(r.x), f(r.y), f(r.w), f(r.h))
}

/// Rectangle d'entrée **local à la surface** (pixels physiques, origine = coin haut-gauche de la surface) → rectangle
/// logique pour `wl_surface.set_input_region` / `wl_region.add`, qui est en coordonnées de surface logiques.
///
/// Aucune origine à soustraire : l'appelant fournit déjà des coordonnées locales. L'arrondi **couvre** le rectangle
/// physique (`floor` de l'origine, `ceil` du bord opposé) pour ne jamais laisser de bande morte de 1 px sur une échelle
/// fractionnaire. `None` si le rectangle est vide.
pub fn input_rect(r: Rect, scale: f32) -> Option<Rect> {
    if r.w <= 0 || r.h <= 0 {
        return None;
    }
    let s = scale.max(1.0);
    let lo = |v: i32| (v as f32 / s).floor() as i32;
    let hi = |v: i32| (v as f32 / s).ceil() as i32;
    let (x0, y0, x1, y1) = (lo(r.x), lo(r.y), hi(r.x + r.w), hi(r.y + r.h));
    Some(Rect::new(x0, y0, x1 - x0, y1 - y0))
}

/// Rectangle logique → physique (taille de buffer = `round(logique × échelle)`).
pub fn to_physical(r: Rect, scale: f32) -> Rect {
    let s = scale.max(1.0);
    let f = |v: i32| (v as f32 * s).round() as i32;
    Rect::new(f(r.x), f(r.y), f(r.w), f(r.h))
}

/// Taille de buffer en pixels pour une taille logique (même arrondi que `to_physical`).
pub fn buffer_size((w, h): (u32, u32), scale: f32) -> (u32, u32) {
    let s = scale.max(1.0);
    (((w as f32 * s).round() as u32).max(1), ((h as f32 * s).round() as u32).max(1))
}

/// Position théorique (logique, absolue) d'une surface ancrée sur `edge`.
/// Le compositeur peut la décaler (autres zones exclusives) : l'UI mesure puis réajuste.
pub fn surface_rect(out: Rect, edge: Edge, margin: i32, (w, h): (i32, i32)) -> Rect {
    let cx = out.x + (out.w - w) / 2;
    let cy = out.y + (out.h - h) / 2;
    match edge {
        Edge::Top => Rect::new(cx, out.y + margin, w, h),
        Edge::Bottom => Rect::new(cx, out.bottom() - margin - h, w, h),
        Edge::Left => Rect::new(out.x + margin, cy, w, h),
        Edge::Right => Rect::new(out.right() - margin - w, cy, w, h),
    }
}

/// Marge (distance au bord) qui amène la surface sur `target` (logique, absolu). Jamais négative.
pub fn margin_for(out: Rect, edge: Edge, target: Rect) -> i32 {
    let m = match edge {
        Edge::Top => target.y - out.y,
        Edge::Bottom => out.bottom() - target.bottom(),
        Edge::Left => target.x - out.x,
        Edge::Right => out.right() - target.right(),
    };
    m.max(0)
}

/// `set_exclusive_zone` (logique) pour réserver `thickness` pixels **physiques** depuis le bord de la sortie. Le compositeur
/// ajoute lui-même la marge de la surface à la zone exclusive : elle est retranchée ici.
pub fn exclusive_zone(thickness: u32, scale: f32, margin: i32) -> i32 {
    ((thickness as f32 / scale.max(1.0)).ceil() as i32 - margin).max(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUT: Rect = Rect::new(1920, 0, 2560, 1440);

    #[test]
    fn bottom_is_centered_and_flush() {
        let r = surface_rect(OUT, Edge::Bottom, 8, (800, 90));
        assert_eq!(r, Rect::new(1920 + 880, 1440 - 8 - 90, 800, 90));
    }

    #[test]
    fn left_and_right() {
        assert_eq!(surface_rect(OUT, Edge::Left, 0, (90, 600)), Rect::new(1920, 420, 90, 600));
        assert_eq!(surface_rect(OUT, Edge::Right, 4, (90, 600)), Rect::new(4480 - 4 - 90, 420, 90, 600));
    }

    #[test]
    fn margin_round_trips() {
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            let r = surface_rect(OUT, edge, 12, (300, 100));
            assert_eq!(margin_for(OUT, edge, r), 12);
        }
        assert_eq!(margin_for(OUT, Edge::Bottom, Rect::new(0, 5000, 10, 10)), 0);
    }

    #[test]
    fn exclusive_zone_follows_the_requested_thickness() {
        assert_eq!(exclusive_zone(58, 1.0, 0), 58);
        assert_eq!(exclusive_zone(58, 1.0, 8), 50);
        assert_eq!(exclusive_zone(87, 1.5, 0), 58);
        assert_eq!(exclusive_zone(4, 1.0, 8), 0);
    }

    #[test]
    fn scale_conversions() {
        let p = Rect::new(200, 100, 400, 180);
        assert_eq!(to_logical(p, 2.0), Rect::new(100, 50, 200, 90));
        assert_eq!(to_physical(to_logical(p, 2.0), 2.0), p);
    }

    #[test]
    fn input_region_is_local_and_divided_by_the_scale() {
        // Dock en bas d'écran (la surface est à y ≈ 1000 de l'écran) : en coordonnées LOCALES la zone cliquable reste
        // dans [0, hauteur[ — jamais de `y` négatif comme avec l'ancienne soustraction de l'origine (`add(429, -603, …)`).
        // Surface 600×90 px physiques à l'échelle 1.5 = 400×60 logiques ; rangée d'icônes à y = 15 px (> 0).
        let local = Rect::new(45, 15, 510, 60);
        assert_eq!(input_rect(local, 1.5), Some(Rect::new(30, 10, 340, 40)));
        // Toute la surface.
        assert_eq!(input_rect(Rect::new(0, 0, 600, 90), 1.5), Some(Rect::new(0, 0, 400, 60)));
        // Échelle entière : même résultat qu'une division exacte.
        assert_eq!(input_rect(Rect::new(20, 10, 100, 50), 2.0), Some(Rect::new(10, 5, 50, 25)));
        assert_eq!(input_rect(Rect::new(20, 10, 100, 50), 1.0), Some(Rect::new(20, 10, 100, 50)));
    }

    #[test]
    fn input_region_rounding_covers_the_physical_rect() {
        let s = 1.5_f32;
        // Bords non alignés : la région logique doit contenir le rectangle physique (aucune bande non cliquable).
        let r = Rect::new(46, 14, 100, 61);
        let l = input_rect(r, s).unwrap();
        assert_eq!(l, Rect::new(30, 9, 68, 41));
        assert!(l.x as f32 * s <= r.x as f32 && (l.x + l.w) as f32 * s >= (r.x + r.w) as f32);
        assert!(l.y as f32 * s <= r.y as f32 && (l.y + l.h) as f32 * s >= (r.y + r.h) as f32);
        // 1.25 : même garantie.
        let l = input_rect(Rect::new(7, 3, 41, 29), 1.25).unwrap();
        assert!(l.x as f32 * 1.25 <= 7.0 && (l.x + l.w) as f32 * 1.25 >= 48.0 && l.y as f32 * 1.25 <= 3.0 && (l.y + l.h) as f32 * 1.25 >= 32.0);
    }

    #[test]
    fn input_region_edge_cases() {
        assert_eq!(input_rect(Rect::new(0, 0, 0, 10), 1.5), None);
        assert_eq!(input_rect(Rect::new(0, 0, 10, -1), 1.5), None);
        // Coordonnées négatives conservées (arrondi vers −∞), jamais clampées silencieusement.
        assert_eq!(input_rect(Rect::new(-3, -3, 9, 9), 1.5), Some(Rect::new(-2, -2, 6, 6)));
        // Échelle < 1 traitée comme 1 (même garde que `to_logical`).
        assert_eq!(input_rect(Rect::new(4, 4, 8, 8), 0.0), Some(Rect::new(4, 4, 8, 8)));
    }

    #[test]
    fn fractional_scale() {
        // 400×60 logiques à 1.5 → 600×90 physiques, et retour exact.
        let l = Rect::new(100, 20, 400, 60);
        let p = to_physical(l, 1.5);
        assert_eq!(p, Rect::new(150, 30, 600, 90));
        assert_eq!(to_logical(p, 1.5), l);
        assert_eq!(buffer_size((400, 60), 1.5), (600, 90));
        // 1.25 : arrondi au pixel le plus proche, jamais 0.
        assert_eq!(buffer_size((401, 61), 1.25), (501, 76));
        assert_eq!(buffer_size((0, 0), 1.25), (1, 1));
        // 1.0 minimum : une échelle absurde ne doit pas agrandir l'espace logique.
        assert_eq!(to_logical(p, 0.0), p);
    }
}
