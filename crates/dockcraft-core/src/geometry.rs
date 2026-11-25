use serde::{Deserialize, Serialize};

/// Rectangle en pixels physiques (coordonnées écran, origine en haut à gauche).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PxRect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl PxRect {
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }
    pub const fn right(&self) -> i32 {
        self.x + self.w as i32
    }
    pub const fn bottom(&self) -> i32 {
        self.y + self.h as i32
    }
    /// Intersection non vide (les bords qui se touchent seulement ne comptent pas).
    pub const fn intersects(&self, o: &Self) -> bool {
        self.x < o.right() && o.x < self.right() && self.y < o.bottom() && o.y < self.bottom()
    }
    pub const fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intersection_ignores_touching_edges() {
        let a = PxRect::new(0, 0, 100, 100);
        assert!(a.intersects(&PxRect::new(99, 99, 10, 10)));
        assert!(!a.intersects(&PxRect::new(100, 0, 10, 10)));
        assert!(!a.intersects(&PxRect::new(-10, 100, 10, 10)));
    }
}
