//! Magnification gaussienne « façon macOS », en une dimension (l'axe principal du Dock).
//!
//! # Principe
//! Le facteur d'échelle local est une gaussienne de la distance au curseur :
//!
//! ```text
//! s(t) = 1 + A · exp(−t² / 2σ²)          avec  A = (facteur_max − 1) · intensité
//! ```
//!
//! Appliquer `s` icône par icône ne suffit pas : l'élargissement décalerait tout. On déforme donc
//! l'axe lui-même : la position écran d'un point `t` de la bande non agrandie est
//!
//! ```text
//! x(t) = x_curseur + G(t − p),    G(τ) = ∫₀^τ s = τ + A·σ·√(π/2)·erf(τ / σ√2)
//! ```
//!
//! * le pic de la gaussienne (le point `p` de la bande) se trouve **exactement sous le curseur** ;
//! * la taille de chaque icône est l'intégrale de `s` sur son étendue : déformation continue,
//!   monotone, sans saut ni chevauchement ;
//! * `p` est choisi pour que **la bande reste centrée** : `(x(0) + x(L)) / 2 = centre`. Ancrer
//!   simplement le point `u` situé sous le curseur ferait grandir le Dock d'un seul côté dès que
//!   la souris est près d'une extrémité (le Dock paraîtrait décentré). `p` est l'unique racine de
//!   `f(p) = p − u − (h/2)·[erf((L−p)/s) − erf(p/s)]`, strictement croissante, trouvée par bissection.
//!
//! `intensity` (0 → 1) est animée par l'UI à l'entrée/sortie du curseur pour éviter tout saut.

use std::f32::consts::{PI, SQRT_2};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MagnifyParams {
    /// Facteur d'agrandissement maximal au centre de la gaussienne (≥ 1).
    pub max_scale: f32,
    /// Écart-type σ, en pixels de l'axe principal.
    pub sigma: f32,
    /// Intensité animée dans [0, 1].
    pub intensity: f32,
}

impl MagnifyParams {
    pub fn amplitude(&self) -> f32 {
        (self.max_scale - 1.0).max(0.0) * self.intensity.clamp(0.0, 1.0)
    }
    /// Agrandissement total de la bande quand le curseur est loin des extrémités : `A·σ·√(2π)`.
    pub fn max_growth(&self) -> f32 {
        (self.max_scale - 1.0).max(0.0) * self.sigma * (2.0 * PI).sqrt()
    }
}

/// Approximation d'Abramowitz & Stegun 7.1.26 (erreur absolue < 1,5·10⁻⁷).
pub fn erf(x: f32) -> f32 {
    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    let x = x.abs();
    let t = 1.0 / (1.0 + 0.327_591_1 * x);
    let poly = ((((1.061_405_4 * t - 1.453_152_1) * t + 1.421_413_8) * t - 0.284_496_74) * t + 0.254_829_6) * t;
    sign * (1.0 - poly * (-x * x).exp())
}

/// Échelle locale `s(distance)` — utile pour le rendu d'effets (ombre, étiquette…).
pub fn gaussian_scale(distance: f32, p: &MagnifyParams) -> f32 {
    let sigma = p.sigma.max(f32::EPSILON);
    1.0 + p.amplitude() * (-(distance * distance) / (2.0 * sigma * sigma)).exp()
}

/// Primitive de `s` : déformation de l'axe, `G(τ)`.
fn warp(tau: f32, p: &MagnifyParams) -> f32 {
    let sigma = p.sigma.max(f32::EPSILON);
    tau + p.amplitude() * sigma * (PI / 2.0).sqrt() * erf(tau / (sigma * SQRT_2))
}

/// Un élément de la bande, avant magnification.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StripItem {
    /// Taille sur l'axe principal (icône ou séparateur).
    pub size: f32,
    /// Espace qui suit l'élément.
    pub gap_after: f32,
}

/// Emplacement final (coordonnées écran) d'un élément.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Span {
    pub start: f32,
    pub size: f32,
    /// `size` / taille d'origine.
    pub scale: f32,
}

impl Span {
    pub fn center(&self) -> f32 {
        self.start + self.size / 2.0
    }
    pub fn end(&self) -> f32 {
        self.start + self.size
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StripLayout {
    pub spans: Vec<Span>,
    /// Début et fin de toute la bande (socle compris), coordonnées écran.
    pub start: f32,
    pub end: f32,
    /// Point de la bande *non agrandie* (même repère que `origin`) qui porte le pic de la gaussienne ;
    /// `None` sans magnification.
    pub focus: Option<f32>,
}

/// Longueur de la bande non agrandie (sans l'espace final).
pub fn unmagnified_length(items: &[StripItem]) -> f32 {
    let mut total = 0.0;
    for (i, it) in items.iter().enumerate() {
        total += it.size;
        if i + 1 < items.len() {
            total += it.gap_after;
        }
    }
    total
}

/// Racine de `f(p) = p − u − (h/2)·[erf((L−p)/s) − erf(p/s)]` (strictement croissante, |racine − u| ≤ h).
fn solve_focus(u: f64, length: f64, h: f64, s: f64) -> f64 {
    let erf64 = |x: f64| f64::from(erf(x as f32));
    let f = |p: f64| p - u - (h / 2.0) * (erf64((length - p) / s) - erf64(p / s));
    let (mut lo, mut hi) = (u - h - 1.0, u + h + 1.0);
    for _ in 0..48 {
        let mid = (lo + hi) / 2.0;
        if f(mid) < 0.0 { lo = mid } else { hi = mid }
    }
    (lo + hi) / 2.0
}

/// Calcule la position écran de chaque élément.
///
/// * `origin` : position écran du début de la bande non agrandie (bande centrée par l'appelant) ;
/// * `cursor` : position écran du curseur sur l'axe principal (`None` = pas de survol).
///
/// Quel que soit le curseur, le milieu de la bande reste celui de la bande non agrandie.
pub fn layout_strip(items: &[StripItem], origin: f32, cursor: Option<f32>, p: &MagnifyParams) -> StripLayout {
    let length = unmagnified_length(items);

    // (position écran du curseur, abscisse du pic dans la bande non agrandie)
    let anchor = cursor.filter(|_| p.amplitude() > 1e-4).map(|c| {
        let sigma = p.sigma.max(f32::EPSILON);
        let h = f64::from(p.amplitude() * sigma * (PI / 2.0).sqrt());
        let s = f64::from(sigma * SQRT_2);
        (c, solve_focus(f64::from(c - origin), f64::from(length), h, s) as f32)
    });
    let screen = |t: f32| match anchor {
        Some((c, peak)) => c + warp(t - peak, p),
        None => origin + t,
    };

    let mut spans = Vec::with_capacity(items.len());
    let mut t = 0.0;
    for it in items {
        let (a, b) = (screen(t), screen(t + it.size));
        let size = b - a;
        spans.push(Span { start: a, size, scale: if it.size > 0.0 { size / it.size } else { 1.0 } });
        t += it.size + it.gap_after;
    }
    StripLayout { spans, start: screen(0.0), end: screen(length), focus: anchor.map(|(_, peak)| origin + peak) }
}

/// Indice de l'élément dont l'étendue (élargie à moitié de l'espace voisin) contient `x`.
pub fn hit_test(layout: &StripLayout, x: f32) -> Option<usize> {
    let n = layout.spans.len();
    (0..n).find(|&i| {
        let lo = if i == 0 { layout.spans[0].start } else { (layout.spans[i - 1].end() + layout.spans[i].start) / 2.0 };
        let hi = if i + 1 == n { layout.spans[i].end() } else { (layout.spans[i].end() + layout.spans[i + 1].start) / 2.0 };
        x >= lo && x < hi
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(n: usize) -> Vec<StripItem> {
        vec![StripItem { size: 48.0, gap_after: 6.0 }; n]
    }
    fn params(i: f32) -> MagnifyParams {
        MagnifyParams { max_scale: 2.0, sigma: 80.0, intensity: i }
    }

    #[test]
    fn erf_matches_reference_values() {
        for (x, want) in [(0.0, 0.0), (0.5, 0.520_499_9), (1.0, 0.842_700_8), (-1.0, -0.842_700_8), (3.0, 0.999_977_9)] {
            assert!((erf(x) - want).abs() < 2e-6, "erf({x})");
        }
    }

    #[test]
    fn no_cursor_means_identity_layout() {
        let l = layout_strip(&items(5), 100.0, None, &params(1.0));
        assert_eq!(l.spans[0].start, 100.0);
        assert!(l.spans.iter().all(|s| s.scale == 1.0 && s.size == 48.0));
    }

    #[test]
    fn zero_intensity_means_identity_layout() {
        let a = layout_strip(&items(5), 100.0, Some(180.0), &params(0.0));
        let b = layout_strip(&items(5), 100.0, None, &params(0.0));
        assert_eq!(a, b);
    }

    #[test]
    fn peak_scale_is_under_the_cursor_and_close_to_max() {
        let it = items(11);
        let center_of_6th = 5.0 * 54.0 + 24.0;
        let l = layout_strip(&it, 0.0, Some(center_of_6th), &params(1.0));
        let (best, _) = l.spans.iter().enumerate().max_by(|a, b| a.1.scale.total_cmp(&b.1.scale)).unwrap();
        assert_eq!(best, 5);
        assert!(l.spans[5].scale > 1.9 && l.spans[5].scale <= 2.0, "{}", l.spans[5].scale);
        assert!(l.spans[0].scale < 1.1);
    }

    #[test]
    fn strip_stays_centered_wherever_the_cursor_is() {
        let it = items(9);
        let len = unmagnified_length(&it);
        let origin = 300.0;
        for cursor in [-50.0, 300.0, 310.0, 380.0, 300.0 + len / 2.0, 300.0 + len - 5.0, 300.0 + len + 80.0] {
            for intensity in [0.3, 1.0] {
                let l = layout_strip(&it, origin, Some(cursor), &params(intensity));
                let mid = (l.start + l.end) / 2.0;
                assert!((mid - (origin + len / 2.0)).abs() < 0.05, "curseur {cursor}: milieu {mid}");
            }
        }
    }

    #[test]
    fn peak_stays_under_the_cursor_even_at_the_ends() {
        let it = items(9);
        let origin = 300.0;
        let len = unmagnified_length(&it);
        for cursor in [305.0, 340.0, 300.0 + len / 2.0, 300.0 + len - 20.0] {
            let l = layout_strip(&it, origin, Some(cursor), &params(1.0));
            let under = l.spans.iter().position(|s| cursor >= s.start && cursor < s.end()).expect("le curseur est sur une icône");
            let max = l.spans.iter().map(|s| s.scale).fold(0.0, f32::max);
            assert!(l.spans[under].scale > max - 0.06, "curseur {cursor}: icône {under} à {} (max {max})", l.spans[under].scale);
        }
    }

    #[test]
    fn layout_is_contiguous_monotone_and_sizes_integrate_s() {
        let it = items(12);
        let p = params(1.0);
        let l = layout_strip(&it, 20.0, Some(250.0), &p);
        for w in l.spans.windows(2) {
            assert!(w[1].start >= w[0].end(), "chevauchement");
            assert!(w[1].start - w[0].end() >= 6.0 - 1e-3);
        }
        let center_unmag = 20.0 + 3.0 * 54.0 + 24.0;
        let expect = 48.0 * gaussian_scale(center_unmag - l.focus.unwrap(), &p);
        assert!((l.spans[3].size - expect).abs() < 0.5);
    }

    #[test]
    fn growth_matches_closed_form_for_central_cursor() {
        let it = items(40);
        let p = params(1.0);
        let len = unmagnified_length(&it);
        let l = layout_strip(&it, 0.0, Some(len / 2.0), &p);
        let growth = (l.end - l.start) - len;
        assert!((growth - p.max_growth()).abs() < 0.5, "{growth} vs {}", p.max_growth());
    }

    #[test]
    fn hit_test_finds_items_and_gaps() {
        let l = layout_strip(&items(4), 0.0, None, &params(0.0));
        assert_eq!(hit_test(&l, 10.0), Some(0));
        assert_eq!(hit_test(&l, 50.0), Some(0));
        assert_eq!(hit_test(&l, 58.0), Some(1));
        assert_eq!(hit_test(&l, -5.0), None);
    }
}
