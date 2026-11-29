//! Chargement asynchrone des icônes : résolution du thème et rastérisation hors du thread UI,
//! envoi des textures au GPU dans `poll()`. Tant qu'une icône n'est pas prête, l'UI affiche un repli.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, mpsc},
    thread,
};

use dockcraft_core::IconRef;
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
}

/// Arrondit à un multiple de 16 : évite de régénérer une texture à chaque variation fractionnaire.
fn bucket(px: u32) -> u32 {
    px.div_ceil(16).max(1) * 16
}

impl IconLoader {
    pub fn new(ctx: &egui::Context, backend: Arc<dyn DesktopBackend>) -> Self {
        let (requests, req_rx) = mpsc::channel::<Request>();
        let (done_tx, results) = mpsc::channel::<Done>();
        let ctx = ctx.clone();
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
        Self { requests, results, textures: HashMap::new(), pending: HashSet::new(), failed: HashSet::new() }
    }

    /// Transfère les icônes prêtes vers le GPU. À appeler une fois par image.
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
    /// Libère les textures des fenêtres qui ont été fermées.
    pub fn retain_windows(&mut self, live: &HashSet<dockcraft_core::WindowId>) {
        self.textures.retain(|k, _| !matches!(k, IconRef::Window(id) if !live.contains(id)));
        self.failed.retain(|k| !matches!(k, IconRef::Window(id) if !live.contains(id)));
    }

}
