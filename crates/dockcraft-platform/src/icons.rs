//! Résolution d'icônes : thème Freedesktop (SVG/PNG rasterisés avec `resvg` / `image`).

use std::{fs, path::{Path, PathBuf}, process::Command};

use crate::backend::IconImage;

/// Thème courant : GSettings (Cinnamon puis GNOME), puis `settings.ini` de GTK, puis `hicolor`.
pub fn detect_icon_theme() -> String {
    for schema in ["org.cinnamon.desktop.interface", "org.gnome.desktop.interface"] {
        if let Ok(out) = Command::new("gsettings").args(["get", schema, "icon-theme"]).output() {
            let s = String::from_utf8_lossy(&out.stdout);
            let theme = s.trim().trim_matches('\'');
            if out.status.success() && !theme.is_empty() {
                return theme.to_owned();
            }
        }
    }
    let cfg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    if let Some(text) = cfg.and_then(|c| fs::read_to_string(c.join("gtk-3.0/settings.ini")).ok()) {
        if let Some(v) = text.lines().find_map(|l| l.strip_prefix("gtk-icon-theme-name=")) {
            return v.trim().to_owned();
        }
    }
    "hicolor".to_owned()
}

/// Chemin d'une icône (nom du thème ou chemin absolu), taille souhaitée en pixels.
pub fn lookup_icon_path(name: &str, size_px: u32, theme: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    if p.is_absolute() {
        return p.exists().then(|| p.to_path_buf());
    }
    let size = u16::try_from(size_px).unwrap_or(512);
    let find = |theme: &str| freedesktop_icons::lookup(name).with_size(size).with_theme(theme).with_cache().find();
    find(theme)
        .or_else(|| find("hicolor"))
        .or_else(|| ["png", "svg"].iter().map(|e| PathBuf::from(format!("/usr/share/pixmaps/{name}.{e}"))).find(|p| p.exists()))
}

/// Charge et met à l'échelle (carré `size_px`, ratio conservé) ; alpha prémultiplié.
pub fn load_icon(path: &Path, size_px: u32) -> Option<IconImage> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "svg" => rasterize_svg(path, size_px),
        "png" => decode_raster(path, size_px),
        _ => None,
    }
}

pub fn resolve_icon(name: &str, size_px: u32, theme: &str) -> Option<IconImage> {
    load_icon(&lookup_icon_path(name, size_px, theme)?, size_px)
}

fn rasterize_svg(path: &Path, size_px: u32) -> Option<IconImage> {
    let data = fs::read(path).ok()?;
    let tree = resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default()).ok()?;
    let size = tree.size();
    let scale = size_px as f32 / size.width().max(size.height());
    let (w, h) = (((size.width() * scale).ceil() as u32).max(1), ((size.height() * scale).ceil() as u32).max(1));
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h)?;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    Some(IconImage { width: w, height: h, rgba_premultiplied: pixmap.take() })
}

fn decode_raster(path: &Path, size_px: u32) -> Option<IconImage> {
    let mut img = image::open(path).ok()?.to_rgba8();
    if img.width().max(img.height()) != size_px {
        let (w, h) = (img.width() as f32, img.height() as f32);
        let k = size_px as f32 / w.max(h);
        img = image::imageops::resize(&img, ((w * k).round() as u32).max(1), ((h * k).round() as u32).max(1), image::imageops::FilterType::Lanczos3);
    }
    let (width, height) = img.dimensions();
    let mut px = img.into_raw();
    for p in px.chunks_exact_mut(4) {
        let a = u32::from(p[3]);
        for c in &mut p[..3] {
            *c = ((u32::from(*c) * a + 127) / 255) as u8;
        }
    }
    Some(IconImage { width, height, rgba_premultiplied: px })
}
