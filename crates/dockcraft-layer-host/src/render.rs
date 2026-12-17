//! Boucle de rendu multi-surfaces : un thread, un `Device` wgpu partagé, et par surface un contexte egui, une surface
//! wgpu et un `Renderer`. Événements du backend → `egui::RawInput`, `egui::Context::run_ui`, wgpu.

use std::{
    ffi::c_void,
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender},
    },
    time::{Duration, Instant},
};

use dockcraft_platform::wayland::{CursorIcon, HostButton, HostCursor, HostEvent, HostModifiers, buffer_size, close_surface, set_surface_cursor};
use egui_wgpu::{
    Renderer, RendererOptions, ScreenDescriptor,
    wgpu::{self, CurrentSurfaceTexture},
};
use raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle, RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle};

use crate::{CloseFn, FrameInfo, HostError, Msg, keys::Xkb};

fn gpu<E: std::fmt::Display>(e: E) -> HostError {
    HostError::Gpu(e.to_string())
}

/// Ce que partagent toutes les surfaces : instance, adaptateur, périphérique et file.
struct Gpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

/// Part GPU propre à une surface. `surface` est déclarée en dernier : elle est détruite après le `Renderer`.
struct SurfGpu {
    renderer: Renderer,
    config: wgpu::SurfaceConfiguration,
    surface: wgpu::Surface<'static>,
}

/// `wl_display` du backend, en tant que `HasDisplayHandle` : wgpu 30 l'exige pour GLES sous Wayland (EGL en a besoin
/// pour créer le contexte), et l'interdit différent de celui passé à `create_surface`.
#[derive(Debug)]
struct WlDisplay(NonNull<c_void>);

// SAFETY : le `wl_display` du backend vit autant que le processus ; libwayland-client est thread-safe par construction
// (une `wl_display` est partageable, les files d'événements sont distinctes) et wgpu n'en fait qu'un usage en lecture.
unsafe impl Send for WlDisplay {}
unsafe impl Sync for WlDisplay {}

impl HasDisplayHandle for WlDisplay {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        // SAFETY : pointeur non nul et valide (voir ci-dessus) pendant toute la vie de `self`.
        Ok(unsafe { DisplayHandle::borrow_raw(RawDisplayHandle::Wayland(WaylandDisplayHandle::new(self.0))) })
    }
}

/// Backends wgpu compilés, dans l'ordre d'essai. Vulkan d'abord : n'instancier que lui évite de charger libEGL + le
/// pilote GL de Mesa (≈ 28 Mio de RSS mesurés) quand Vulkan fonctionne ; GLES n'est qu'un repli.
fn backend_order() -> Vec<wgpu::Backends> {
    vec![
        #[cfg(feature = "vulkan")]
        wgpu::Backends::VULKAN,
        #[cfg(feature = "gles")]
        wgpu::Backends::GL,
    ]
}

fn make_surface(instance: &wgpu::Instance, display: NonNull<c_void>, surface: NonNull<c_void>) -> Result<wgpu::Surface<'static>, HostError> {
    // SAFETY : les pointeurs appartiennent au backend Wayland, qui survit à l'hôte (même processus) ; une surface
    // secondaire reste valide jusqu'à `close_surface`, appelé seulement après la destruction de cette `wgpu::Surface`.
    unsafe {
        instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(RawDisplayHandle::Wayland(WaylandDisplayHandle::new(display))),
            raw_window_handle: RawWindowHandle::Wayland(WaylandWindowHandle::new(surface)),
        })
    }
    .map_err(gpu)
}

/// Crée l'instance, choisit l'adaptateur avec la 1re surface (Vulkan d'abord, GLES en repli) et ouvre le périphérique.
fn init_gpu(display: usize, surface: usize) -> Result<(Gpu, wgpu::Surface<'static>), HostError> {
    let display = NonNull::new(display as *mut c_void).ok_or_else(|| gpu("wl_display nul"))?;
    let surface_ptr = NonNull::new(surface as *mut c_void).ok_or_else(|| gpu("wl_surface nul"))?;
    let mut last_err = gpu("aucun backend wgpu compilé (features `vulkan` / `gles`)");

    for backends in backend_order() {
        let mut desc = wgpu::InstanceDescriptor::new_with_display_handle(Box::new(WlDisplay(display)));
        desc.backends = backends;
        let instance = wgpu::Instance::new(desc);
        let surf = match make_surface(&instance, display, surface_ptr) {
            Ok(s) => s,
            Err(e) => {
                last_err = e;
                continue;
            }
        };
        let adapter = match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower, // un dock ne doit pas réveiller le GPU discret
            compatible_surface: Some(&surf),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        })) {
            Ok(a) => a,
            Err(e) => {
                tracing::info!("backend {backends:?} indisponible : {e}");
                last_err = gpu(e);
                continue;
            }
        };
        tracing::info!("GPU: {:?}", adapter.get_info());
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            // Blocs d'allocation GPU plus petits : un dock n'a que quelques textures (effet non mesuré sur GPU réel).
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .map_err(gpu)?;
        return Ok((Gpu { instance, adapter, device, queue }, surf));
    }
    Err(last_err)
}

/// Configure une surface (format, alpha, présentation) et lui associe son `Renderer`.
fn configure_surface(gpu_state: &Gpu, adapter_surface: wgpu::Surface<'static>, size_px: [u32; 2]) -> Result<SurfGpu, HostError> {
    let caps = adapter_surface.get_capabilities(&gpu_state.adapter);
    // egui écrit dans un framebuffer linéaire (non sRGB) en alpha prémultiplié.
    let format = caps.formats.iter().copied().find(|f| !f.is_srgb()).or(caps.formats.first().copied()).ok_or_else(|| gpu("aucun format de surface"))?;
    let alpha_mode = [wgpu::CompositeAlphaMode::PreMultiplied, wgpu::CompositeAlphaMode::PostMultiplied]
        .into_iter()
        .find(|m| caps.alpha_modes.contains(m))
        .unwrap_or(caps.alpha_modes.first().copied().unwrap_or(wgpu::CompositeAlphaMode::Auto));
    if alpha_mode == wgpu::CompositeAlphaMode::Opaque {
        tracing::warn!("surface sans transparence : fond opaque");
    }
    let config = wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        color_space: wgpu::SurfaceColorSpace::Auto,
        width: size_px[0].max(1),
        height: size_px[1].max(1),
        present_mode: wgpu::PresentMode::Fifo, // calé sur les frame callbacks : pas de redessin inutile
        desired_maximum_frame_latency: 2,
        alpha_mode,
        view_formats: vec![],
    };
    adapter_surface.configure(&gpu_state.device, &config);
    let renderer = Renderer::new(&gpu_state.device, format, RendererOptions::default());
    Ok(SurfGpu { renderer, config, surface: adapter_surface })
}

/// `egui::CursorIcon` → curseur Wayland (noms CSS / `cursor-icon`, donc `wp_cursor_shape_v1` ou thème xcursor).
fn cursor(c: egui::CursorIcon) -> HostCursor {
    use egui::CursorIcon as E;
    let i = match c {
        E::None => return HostCursor::Hidden,
        E::Default => CursorIcon::Default,
        E::ContextMenu => CursorIcon::ContextMenu,
        E::Help => CursorIcon::Help,
        E::PointingHand => CursorIcon::Pointer,
        E::Progress => CursorIcon::Progress,
        E::Wait => CursorIcon::Wait,
        E::Cell => CursorIcon::Cell,
        E::Crosshair => CursorIcon::Crosshair,
        E::Text => CursorIcon::Text,
        E::VerticalText => CursorIcon::VerticalText,
        E::Alias => CursorIcon::Alias,
        E::Copy => CursorIcon::Copy,
        E::Move => CursorIcon::Move,
        E::NoDrop => CursorIcon::NoDrop,
        E::NotAllowed => CursorIcon::NotAllowed,
        E::Grab => CursorIcon::Grab,
        E::Grabbing => CursorIcon::Grabbing,
        E::AllScroll => CursorIcon::AllScroll,
        E::ResizeHorizontal => CursorIcon::EwResize,
        E::ResizeNeSw => CursorIcon::NeswResize,
        E::ResizeNwSe => CursorIcon::NwseResize,
        E::ResizeVertical => CursorIcon::NsResize,
        E::ResizeEast => CursorIcon::EResize,
        E::ResizeSouthEast => CursorIcon::SeResize,
        E::ResizeSouth => CursorIcon::SResize,
        E::ResizeSouthWest => CursorIcon::SwResize,
        E::ResizeWest => CursorIcon::WResize,
        E::ResizeNorthWest => CursorIcon::NwResize,
        E::ResizeNorth => CursorIcon::NResize,
        E::ResizeNorthEast => CursorIcon::NeResize,
        E::ResizeColumn => CursorIcon::ColResize,
        E::ResizeRow => CursorIcon::RowResize,
        E::ZoomIn => CursorIcon::ZoomIn,
        E::ZoomOut => CursorIcon::ZoomOut,
    };
    HostCursor::Icon(i)
}

/// Modificateurs Wayland → egui (Linux : `command` = Ctrl, pas de `mac_cmd` ; Logo n'existe pas dans egui).
fn modifiers(m: HostModifiers) -> egui::Modifiers {
    egui::Modifiers { alt: m.alt, ctrl: m.ctrl, shift: m.shift, mac_cmd: false, command: m.ctrl }
}

fn button(b: HostButton) -> egui::PointerButton {
    match b {
        HostButton::Primary => egui::PointerButton::Primary,
        HostButton::Secondary => egui::PointerButton::Secondary,
        HostButton::Middle => egui::PointerButton::Middle,
        HostButton::Extra1 => egui::PointerButton::Extra1,
        HostButton::Extra2 => egui::PointerButton::Extra2,
    }
}

// ── surfaces ─────────────────────────────────────────────────────────────────────────────────

pub(crate) type UiFn = Box<dyn FnMut(&egui::Context, &FrameInfo) + Send>;

/// Description d'une surface à gérer, créée côté appelant (les pointeurs natifs ne sont pas `Send` : ils voyagent en `usize`).
pub(crate) struct Init {
    pub key: u64,
    pub display: usize,
    pub surface: usize,
    pub rx_host: Receiver<HostEvent>,
    pub ui: UiFn,
    pub open: Arc<AtomicBool>,
    pub on_close: Option<CloseFn>,
    /// Surface principale (le dock) : sa fermeture arrête tout l'hôte.
    pub main: bool,
}

struct Surf {
    key: u64,
    display: usize,
    surface_ptr: usize,
    rx_host: Receiver<HostEvent>,
    ui: UiFn,
    open: Arc<AtomicBool>,
    on_close: Option<CloseFn>,
    main: bool,
    ctx: egui::Context,
    gpu: Option<SurfGpu>,
    size_pts: egui::Vec2, // taille logique confirmée
    scale: f32,
    pointer: egui::Pos2,
    mods: egui::Modifiers,
    events: Vec<egui::Event>,
    hovered: Vec<egui::HoveredFile>,
    dropped: Vec<egui::DroppedFileHandle>,
    repaint_at: Option<Instant>,
    dirty: bool,
    last_cursor: Option<HostCursor>,
    pending_free: Vec<egui::TextureId>,
    closed: bool,
}

/// Répétition de la touche maintenue (le compositeur ne la génère pas : c'est au client de le faire).
struct Repeat {
    key: u64,
    evdev: u32,
    next: Instant,
}

/// État commun à toutes les surfaces.
struct Rt {
    gpu: Option<Gpu>,
    xkb: Xkb,
    /// (débit Hz, délai ms) annoncés par le compositeur.
    repeat_cfg: (i32, i32),
    repeat: Option<Repeat>,
}

impl Surf {
    fn new(i: Init, tx_self: &Sender<Msg>) -> Self {
        let ctx = egui::Context::default();
        let (tx, key) = (tx_self.clone(), i.key);
        ctx.set_request_repaint_callback(move |info| {
            let _ = tx.send(Msg::Repaint(key, info.delay));
        });
        Self {
            key: i.key,
            display: i.display,
            surface_ptr: i.surface,
            rx_host: i.rx_host,
            ui: i.ui,
            open: i.open,
            on_close: i.on_close,
            main: i.main,
            ctx,
            gpu: None,
            size_pts: egui::Vec2::ZERO,
            scale: 1.0,
            pointer: egui::Pos2::ZERO,
            mods: egui::Modifiers::NONE,
            events: Vec::new(),
            hovered: Vec::new(),
            dropped: Vec::new(),
            repaint_at: Some(Instant::now()),
            dirty: true,
            last_cursor: None,
            pending_free: Vec::new(),
            closed: false,
        }
    }

    fn request_repaint(&mut self, delay: Duration) {
        let at = Instant::now() + delay;
        self.repaint_at = Some(self.repaint_at.map_or(at, |cur| cur.min(at)));
    }

    /// Crée la surface wgpu à la 1re `configure` (attacher un buffer avant est une erreur de protocole), puis la redimensionne.
    fn configure(&mut self, rt: &mut Rt, size: (u32, u32), scale: f32) -> Result<(), HostError> {
        let (w, h, s) = (size.0 as f32, size.1 as f32, scale.max(1.0));
        if self.size_pts == egui::vec2(w, h) && self.scale == s && self.gpu.is_some() {
            return Ok(());
        }
        self.size_pts = egui::vec2(w, h);
        self.scale = s;
        // Même arrondi que le backend (`wp_viewport` : taille logique entière ; buffer = round(logique × échelle)).
        let (bw, bh) = buffer_size(size, s);
        match self.gpu.as_mut() {
            Some(g) => {
                g.config.width = bw.max(1);
                g.config.height = bh.max(1);
                if let Some(shared) = &rt.gpu {
                    g.surface.configure(&shared.device, &g.config);
                }
            }
            None => {
                let (display, surface) = (self.display, self.surface_ptr);
                let surf = match rt.gpu.as_ref() {
                    Some(shared) => make_surface(
                        &shared.instance,
                        NonNull::new(display as *mut c_void).ok_or_else(|| gpu("wl_display nul"))?,
                        NonNull::new(surface as *mut c_void).ok_or_else(|| gpu("wl_surface nul"))?,
                    )?,
                    None => {
                        let (g, surf) = init_gpu(display, surface)?;
                        rt.gpu = Some(g);
                        surf
                    }
                };
                self.gpu = Some(configure_surface(rt.gpu.as_ref().expect("gpu initialisé"), surf, [bw, bh])?);
            }
        }
        self.dirty = true;
        Ok(())
    }

    /// Vide le canal du backend vers l'état egui de la surface.
    fn drain(&mut self, rt: &mut Rt) -> Result<(), HostError> {
        while let Ok(ev) = self.rx_host.try_recv() {
            match ev {
                HostEvent::Configure { size, scale } => self.configure(rt, size, scale)?,
                HostEvent::PointerMoved { x, y } => {
                    self.pointer = egui::pos2(x, y);
                    self.events.push(egui::Event::PointerMoved(self.pointer));
                }
                HostEvent::PointerLeft => self.events.push(egui::Event::PointerGone),
                HostEvent::Button { pressed, button: b } => self.events.push(egui::Event::PointerButton { pos: self.pointer, button: button(b), pressed, modifiers: self.mods }),
                HostEvent::Scroll { dx, dy } => self.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(dx, dy),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: self.mods,
                }),
                // Repli sans keymap (dock en `OnDemand` avant le 1er `enter`) : masques conventionnels.
                HostEvent::Modifiers(m) if !rt.xkb.has_state() => {
                    self.mods = modifiers(m);
                    self.events.push(egui::Event::ModifiersChanged(self.mods));
                }
                HostEvent::Modifiers(_) => {}
                HostEvent::KeyboardKeymap { generation, text } => rt.xkb.set_keymap(generation, &text),
                HostEvent::KeyboardModifiers { depressed, latched, locked, group } => {
                    rt.xkb.update_mask(depressed, latched, locked, group);
                    let m = rt.xkb.modifiers();
                    if m != self.mods {
                        self.mods = m;
                        self.events.push(egui::Event::ModifiersChanged(m));
                    }
                }
                HostEvent::KeyboardRepeat { rate, delay } => rt.repeat_cfg = (rate, delay),
                HostEvent::Key { keycode, pressed } => {
                    self.events.extend(rt.xkb.key_events(keycode, pressed, false));
                    let (rate, delay) = rt.repeat_cfg;
                    if pressed && rate > 0 && rt.xkb.repeats(keycode) {
                        rt.repeat = Some(Repeat { key: self.key, evdev: keycode, next: Instant::now() + Duration::from_millis(delay.max(0) as u64) });
                    } else if !pressed && rt.repeat.as_ref().is_some_and(|r| r.key == self.key && r.evdev == keycode) {
                        rt.repeat = None;
                    }
                }
                HostEvent::KeyboardLeft => {
                    if rt.repeat.as_ref().is_some_and(|r| r.key == self.key) {
                        rt.repeat = None;
                    }
                    if self.mods != egui::Modifiers::NONE {
                        self.mods = egui::Modifiers::NONE;
                        self.events.push(egui::Event::ModifiersChanged(self.mods));
                    }
                }
                // Glisser-déposer : egui n'a pas d'événement dédié, il lit `raw.hovered_files` / `raw.dropped_files`.
                // La position passe par un `PointerMoved` : `ctx.input(|i| i.pointer.hover_pos())` donne l'endroit du dépôt.
                HostEvent::DragHover { x, y } => {
                    self.pointer = egui::pos2(x, y);
                    self.events.push(egui::Event::PointerMoved(self.pointer));
                    self.hovered = vec![egui::HoveredFile { path: None, mime: dockcraft_uri_mime() }];
                }
                HostEvent::DragLeft => self.hovered.clear(),
                HostEvent::Drop { x, y, paths } => {
                    self.pointer = egui::pos2(x, y);
                    self.events.push(egui::Event::PointerMoved(self.pointer));
                    self.hovered.clear();
                    self.dropped = paths.into_iter().map(|p| Arc::new(NativeFile(p)) as egui::DroppedFileHandle).collect();
                }
                HostEvent::Closed => self.closed = true,
            }
            self.dirty = true;
        }
        Ok(())
    }

    /// Dessine une frame si nécessaire.
    fn render(&mut self, rt: &mut Rt, start: Instant) -> Result<(), HostError> {
        let due = self.repaint_at.is_some_and(|at| Instant::now() >= at);
        let (Some(g), Some(shared)) = (self.gpu.as_mut(), rt.gpu.as_ref()) else { return Ok(()) };
        if !(self.dirty || due) || self.size_pts.x < 1.0 || self.size_pts.y < 1.0 {
            return Ok(());
        }
        self.dirty = false;
        self.repaint_at = None;

        // ── egui ──────────────────────────────────────────────────────────────────────────────
        self.ctx.set_pixels_per_point(self.scale);
        let viewport = egui::ViewportInfo { native_pixels_per_point: Some(self.scale), focused: Some(true), ..Default::default() };
        let raw = egui::RawInput {
            viewport_id: egui::ViewportId::ROOT,
            viewports: std::iter::once((egui::ViewportId::ROOT, viewport)).collect(),
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size_pts)),
            time: Some(start.elapsed().as_secs_f64()),
            events: std::mem::take(&mut self.events),
            hovered_files: self.hovered.clone(),
            dropped_files: std::mem::take(&mut self.dropped),
            focused: true,
            ..Default::default()
        };
        let info = FrameInfo { size_points: self.size_pts, pixels_per_point: self.scale };
        let ui = &mut self.ui;
        let mut out = self.ctx.run_ui(raw, |root_ui| ui(root_ui, &info));
        if let Some(v) = out.viewport_output.get(&egui::ViewportId::ROOT)
            && v.repaint_delay != Duration::MAX
        {
            self.repaint_at = Some(Instant::now() + v.repaint_delay);
        }
        // Curseur : egui le recalcule à chaque frame d'après ce qui est survolé ; on ne signale que les changements
        // (le backend mémorise le dernier choix par surface et le rejoue à chaque entrée du pointeur).
        let wanted = cursor(out.platform_output.cursor_icon);
        if self.last_cursor != Some(wanted) {
            set_surface_cursor(self.key, wanted);
            self.last_cursor = Some(wanted);
        }
        let jobs = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        // egui ≥ 0.37 : `TexturesDelta` panique au `Drop` (debug) si ses deltas n'ont pas été consommés → on les prend.
        // Les libérations attendent une frame réellement présentée (elles survivent à une frame sautée).
        for (id, deltas) in std::mem::take(&mut out.textures_delta.set) {
            for delta in deltas {
                g.renderer.update_texture(&shared.device, &shared.queue, id, &delta);
            }
        }
        self.pending_free.extend(std::mem::take(&mut out.textures_delta.free));

        // ── wgpu ──────────────────────────────────────────────────────────────────────────────
        // wgpu 30 : get_current_texture retourne un enum CurrentSurfaceTexture, plus un Result.
        let frame = match g.surface.get_current_texture() {
            CurrentSurfaceTexture::Success(f) => f,
            CurrentSurfaceTexture::Suboptimal(f) => {
                // Utilisable mais ne correspond plus à la surface : reconfigure pour la suite.
                g.surface.configure(&shared.device, &g.config);
                f
            }
            CurrentSurfaceTexture::Outdated | CurrentSurfaceTexture::Lost => {
                g.surface.configure(&shared.device, &g.config);
                self.dirty = true;
                return Ok(());
            }
            CurrentSurfaceTexture::Timeout | CurrentSurfaceTexture::Occluded => {
                self.dirty = true;
                return Ok(());
            }
            CurrentSurfaceTexture::Validation => return Err(gpu("validation error sur get_current_texture")),
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let screen = ScreenDescriptor { size_in_pixels: [g.config.width, g.config.height], pixels_per_point: self.scale };
        let mut encoder = shared.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("dockcraft-host") });
        let extra = g.renderer.update_buffers(&shared.device, &shared.queue, &mut encoder, &jobs, &screen);
        {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("dockcraft-host"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            g.renderer.render(&mut pass, &jobs, &screen);
        }
        shared.queue.submit(extra.into_iter().chain(std::iter::once(encoder.finish())));
        shared.queue.present(frame);
        for id in self.pending_free.drain(..) {
            g.renderer.free_texture(&id);
        }
        Ok(())
    }

    /// Libère la surface : GPU d'abord (la swapchain ne doit pas survivre à la `wl_surface`), puis objets Wayland.
    fn finish(mut self) {
        self.gpu = None;
        self.open.store(false, Ordering::SeqCst);
        if !self.main {
            close_surface(self.key);
        }
        if let Some(cb) = &self.on_close {
            cb();
        }
    }
}

/// Fichier déposé : egui n'en connaît que le chemin ; le contenu est lu à la demande (`bytes`).
#[derive(Debug)]
struct NativeFile(std::path::PathBuf);

impl egui::DroppedFile for NativeFile {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

fn dockcraft_uri_mime() -> String {
    "text/uri-list".to_owned()
}

pub(crate) fn run(rx: Receiver<Msg>, tx_self: Sender<Msg>, first: Init) -> Result<(), HostError> {
    let start = Instant::now();
    let mut rt = Rt { gpu: None, xkb: Xkb::new(), repeat_cfg: (0, 0), repeat: None };
    let mut surfs: Vec<Surf> = vec![Surf::new(first, &tx_self)];
    let mut result = Ok(());

    'main: loop {
        // Prochaine échéance : redessin demandé par une surface ou répétition de touche.
        let next = surfs.iter().filter_map(|s| s.repaint_at).chain(rt.repeat.as_ref().map(|r| r.next)).min();
        let msg = match next {
            Some(at) => rx.recv_timeout(at.saturating_duration_since(Instant::now())).ok(),
            None => match rx.recv() {
                Ok(m) => Some(m),
                Err(_) => break 'main,
            },
        };
        match msg {
            Some(Msg::Stop) => break 'main,
            Some(Msg::Repaint(key, d)) => {
                if let Some(s) = surfs.iter_mut().find(|s| s.key == key) {
                    s.request_repaint(d);
                }
            }
            Some(Msg::Open(init)) => surfs.push(Surf::new(*init, &tx_self)),
            Some(Msg::Close(key)) => {
                if let Some(s) = surfs.iter_mut().find(|s| s.key == key) {
                    s.closed = true;
                }
            }
            Some(Msg::Wake) | None => {}
        }

        // Répétition de touche : on injecte un appui « répété » dans la surface qui a le focus.
        if let Some(r) = rt.repeat.as_mut().filter(|r| Instant::now() >= r.next) {
            let interval = Duration::from_secs_f64(1.0 / rt.repeat_cfg.0.max(1) as f64);
            r.next = Instant::now() + interval;
            let (key, evdev) = (r.key, r.evdev);
            if let Some(s) = surfs.iter_mut().find(|s| s.key == key) {
                s.events.extend(rt.xkb.key_events(evdev, true, true));
                s.dirty = true;
            }
        }

        for s in &mut surfs {
            let step = s.drain(&mut rt).and_then(|()| if s.closed { Ok(()) } else { s.render(&mut rt, start) });
            if let Err(e) = step {
                if s.main {
                    result = Err(e);
                    break 'main;
                }
                tracing::error!("surface secondaire fermée (erreur de rendu) : {e}");
                s.closed = true;
            }
        }

        // Surfaces fermées (par le compositeur, par l'application ou sur erreur).
        let (closed, alive): (Vec<_>, Vec<_>) = surfs.into_iter().partition(|s| s.closed);
        surfs = alive;
        let main_closed = closed.iter().any(|s| s.main);
        for s in closed {
            s.finish();
        }
        if main_closed {
            break 'main;
        }
    }

    // Arrêt : les surfaces secondaires d'abord, la principale ensuite.
    surfs.sort_by_key(|s| s.main);
    for s in surfs {
        s.finish();
    }
    result
}
