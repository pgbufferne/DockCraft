//! Chargement asynchrone des icônes : résolution du thème et rastérisation hors du thread UI,
//! envoi des textures au GPU dans `poll()`. Tant qu'une icône n'est pas prête, l'UI affiche un repli.
//!
//! Un second worker capture des miniatures de fenêtres (`window_thumbnail`) à la demande, pour
//! le mode « HoverPreviewMode::Thumbnails » — rafraîchies toutes les 1,5 s tant qu'elles sont survolées.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, mpsc},
    thread,
    time::Instant,
};

use dockcraft_core::{IconRef, WindowId};
use dockcraft_platform::{DesktopBackend, IconImage, icons};

struct Request {
    icon: IconRef,
    px: u32,
}

struct Done {
    icon: IconRef,
    px: u32,
    image: Option<IconImage>,
}

pub struct IconLoader {
    requests: mpsc::Sender<Request>,
    results: mpsc::Receiver<Done>,
    textures: HashMap<IconRef, (u32, egui::TextureHandle)>,
    pending: HashSet<(IconRef, u32)>,
    failed: HashSet<IconRef>,

    thumb_requests: mpsc::Sender<WindowId>,
    thumb_results: mpsc::Receiver<(WindowId, Option<IconImage>)>,
    thumbs: HashMap<WindowId, (Instant, egui::TextureHandle)>,
    thumb_pending: HashSet<WindowId>,
}

/// Arrondit à un multiple de 16 : évite de régénérer une texture à chaque variation fractionnaire.
fn bucket(px: u32) -> u32 {
    px.div_ceil(16).max(1) * 16
}

impl IconLoader {
    pub fn new(ctx: &egui::Context, backend: Arc<dyn DesktopBackend>) -> Self {
        let (requests, req_rx) = mpsc::channel::<Request>();
        let (done_tx, results) = mpsc::channel::<Done>();
        let (thumb_requests, thumb_req_rx) = mpsc::channel::<WindowId>();
        let (thumb_done_tx, thumb_results) = mpsc::channel::<(WindowId, Option<IconImage>)>();

        // Worker « icônes » (déjà existant).
        {
            let ctx = ctx.clone();
            let backend = Arc::clone(&backend);
            thread::Builder::new()
                .name("dockcraft-icons".into())
                .spawn(move || {
                    let theme = icons::detect_icon_theme(); // lance `gsettings` : hors du thread UI
                    tracing::debug!("thème d'icônes: {theme}");
                    for Request { icon, px } in req_rx {
                        let image = match &icon {
                            IconRef::Named(name) => icons::resolve_icon(name, px, &theme).or_else(|| icons::resolve_icon("application-x-executable", px, &theme)),
                            IconRef::Window(id) => backend.window_icon(*id, px).ok().flatten(),
                        };
                        if done_tx.send(Done { icon, px, image }).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                })
                .ok();
        }

        // Worker « miniatures » (nouveau) : capture à la volée, 320×200 max.
        {
            let ctx = ctx.clone();
            let backend = Arc::clone(&backend);
            thread::Builder::new()
                .name("dockcraft-thumbs".into())
                .spawn(move || {
                    for id in thumb_req_rx {
                        let image = backend.window_thumbnail(id, 320, 200).ok().flatten();
                        if thumb_done_tx.send((id, image)).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                })
                .ok();
        }

        Self {
            requests,
            results,
            textures: HashMap::new(),
            pending: HashSet::new(),
            failed: HashSet::new(),
            thumb_requests,
            thumb_results,
            thumbs: HashMap::new(),
            thumb_pending: HashSet::new(),
        }
    }

    /// Transfère les icônes et miniatures prêtes vers le GPU. À appeler une fois par image.
    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(Done { icon, px, image }) = self.results.try_recv() {
            self.pending.remove(&(icon.clone(), px));
            match image {
                Some(img) => {
                    let color = egui::ColorImage::from_rgba_premultiplied([img.width as usize, img.height as usize], &img.rgba_premultiplied);
                    let tex = ctx.load_texture(format!("{icon:?}@{px}"), color, egui::TextureOptions::LINEAR);
                    self.textures.insert(icon, (px, tex));
                }
                None => {
                    self.failed.insert(icon);
                }
            }
        }
        while let Ok((id, image)) = self.thumb_results.try_recv() {
            self.thumb_pending.remove(&id);
            if let Some(img) = image {
                let color = egui::ColorImage::from_rgba_premultiplied([img.width as usize, img.height as usize], &img.rgba_premultiplied);
                let tex = ctx.load_texture(format!("thumb-{id:?}"), color, egui::TextureOptions::LINEAR);
                self.thumbs.insert(id, (Instant::now(), tex));
            }
        }
    }

    /// Texture de l'icône à la taille demandée (en pixels physiques) ; déclenche le chargement si besoin.
    pub fn texture(&mut self, icon: &IconRef, wanted_px: u32) -> Option<egui::TextureId> {
        let px = bucket(wanted_px);
        match self.textures.get(icon) {
            Some((have, tex)) if *have >= px => return Some(tex.id()),
            _ => {}
        }
        if !self.failed.contains(icon) && self.pending.insert((icon.clone(), px)) {
            let _ = self.requests.send(Request { icon: icon.clone(), px });
        }
        self.textures.get(icon).map(|(_, t)| t.id()) // version plus petite en attendant
    }

    /// Texture miniature d'une fenêtre ouverte (rafraîchie toutes les 1,5 s au survol).
    pub fn thumbnail(&mut self, id: WindowId) -> Option<(egui::TextureId, egui::Vec2)> {
        let stale = self.thumbs.get(&id).is_none_or(|(t, _)| t.elapsed().as_secs_f32() > 1.5);
        if stale && self.thumb_pending.insert(id) {
            let _ = self.thumb_requests.send(id);
        }
        self.thumbs.get(&id).map(|(_, tex)| (tex.id(), tex.size_vec2()))
    }

    /// Libère les textures des fenêtres qui ont été fermées.
    pub fn retain_windows(&mut self, live: &HashSet<WindowId>) {
        self.textures.retain(|k, _| !matches!(k, IconRef::Window(id) if !live.contains(id)));
        self.failed.retain(|k| !matches!(k, IconRef::Window(id) if !live.contains(id)));
        self.thumbs.retain(|id, _| live.contains(id));
        self.thumb_pending.retain(|id| live.contains(id));
    }
}