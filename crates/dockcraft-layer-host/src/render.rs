//! Boucle de rendu : événements du backend → `egui::RawInput`, `egui::Context::run`, wgpu.

use std::{
    ffi::c_void,
    ptr::NonNull,
    sync::mpsc::{Receiver, Sender},
    time::{Duration, Instant},
};

use dockcraft_platform::wayland::{CursorIcon, HostButton, HostCursor, HostEvent, HostModifiers, buffer_size, set_host_cursor};
use egui_wgpu::{
    Renderer, RendererOptions, ScreenDescriptor,
    wgpu::{self, CurrentSurfaceTexture},
};
use raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle, RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle};

use crate::{FrameInfo, HostError, Msg};

fn gpu<E: std::fmt::Display>(e: E) -> HostError {
    HostError::Gpu(e.to_string())
}

struct Gpu {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    renderer: Renderer,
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
    let mut v = Vec::new();
    #[cfg(feature = "vulkan")]
    v.push(wgpu::Backends::VULKAN);
    #[cfg(feature = "gles")]
    v.push(wgpu::Backends::GL);
    v
}

fn init_gpu(display: usize, surface: usize, size_px: [u32; 2]) -> Result<Gpu, HostError> {
    let display = NonNull::new(display as *mut c_void).ok_or_else(|| gpu("wl_display nul"))?;
    let surface_ptr = NonNull::new(surface as *mut c_void).ok_or_else(|| gpu("wl_surface nul"))?;
    let mut last_err = gpu("aucun backend wgpu compilé (features `vulkan` / `gles`)");

    for backends in backend_order() {
        let mut desc = wgpu::InstanceDescriptor::new_with_display_handle(Box::new(WlDisplay(display)));
        desc.backends = backends;
        let instance = wgpu::Instance::new(desc);

        // SAFETY : les pointeurs appartiennent au backend Wayland, qui survit à l'hôte (même processus,
        // `host_handles` les garde vivants tant que la surface layer-shell existe).
        let surface = match unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(RawDisplayHandle::Wayland(WaylandDisplayHandle::new(display))),
                raw_window_handle: RawWindowHandle::Wayland(WaylandWindowHandle::new(surface_ptr)),
            })
        } {
            Ok(s) => s,
            Err(e) => {
                last_err = gpu(e);
                continue;
            }
        };
        let adapter = match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower, // un dock ne doit pas réveiller le GPU discret
            compatible_surface: Some(&surface),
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
        return finish_gpu(surface, &adapter, size_px);
    }
    Err(last_err)
}

fn finish_gpu(surface: wgpu::Surface<'static>, adapter: &wgpu::Adapter, size_px: [u32; 2]) -> Result<Gpu, HostError> {
    tracing::info!("GPU: {:?}", adapter.get_info());
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        // Blocs d'allocation GPU plus petits : un dock n'a que quelques textures (effet non mesuré sur GPU réel).
        memory_hints: wgpu::MemoryHints::MemoryUsage,
        ..Default::default()
    }))
    .map_err(gpu)?;

    let caps = surface.get_capabilities(adapter);
    // egui écrit dans un framebuffer linéaire (non sRGB) en alpha prémultiplié.
    let format = caps.formats.iter().copied().find(|f| !f.is_srgb()).or(caps.formats.first().copied()).ok_or_else(|| gpu("aucun format de surface"))?;
    let alpha_mode = [wgpu::CompositeAlphaMode::PreMultiplied, wgpu::CompositeAlphaMode::PostMultiplied]
        .into_iter()
        .find(|m| caps.alpha_modes.contains(m))
        .unwrap_or(caps.alpha_modes.first().copied().unwrap_or(wgpu::CompositeAlphaMode::Auto));
    if alpha_mode == wgpu::CompositeAlphaMode::Opaque {
        tracing::warn!("surface sans transparence : le dock aura un fond opaque");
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
    surface.configure(&device, &config);
    let renderer = Renderer::new(&device, format, RendererOptions::default());
    Ok(Gpu { surface, device, queue, config, renderer })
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

pub(crate) fn run<F>(
    display: usize,
    surface: usize,
    rx: Receiver<Msg>,
    rx_host: Receiver<HostEvent>,
    repaint_tx: Sender<Msg>,
    mut ui: F,
) -> Result<(), HostError>
where
    F: FnMut(&egui::Context, &FrameInfo) + Send + 'static,
{
    let ctx = egui::Context::default();
    ctx.set_request_repaint_callback(move |info| {
        let _ = repaint_tx.send(Msg::Repaint(info.delay));
    });

    let start = Instant::now();
    let mut gpu_state: Option<Gpu> = None;
    let mut size_pts = egui::Vec2::ZERO; // taille logique confirmée
    let mut scale = 1.0_f32;
    let mut pointer = egui::Pos2::ZERO;
    let mut events: Vec<egui::Event> = Vec::new();
    let mut repaint_at: Option<Instant> = Some(Instant::now());
    let mut dirty = true;
    let mut last_cursor: Option<HostCursor> = None;
    let mut mods = HostModifiers::default();
    let mut pending_free: Vec<egui::TextureId> = Vec::new();

    loop {
        // Attente : jusqu'à l'échéance de redessin, sinon indéfiniment.
        let msg = match repaint_at {
            Some(at) => rx.recv_timeout(at.saturating_duration_since(Instant::now())).ok(),
            None => Some(rx.recv().map_err(|_| HostError::Stopped)?),
        };
        match msg {
            Some(Msg::Stop) => return Ok(()),
            Some(Msg::Repaint(d)) => {
                let at = Instant::now() + d;
                repaint_at = Some(repaint_at.map_or(at, |cur| cur.min(at)));
            }
            Some(Msg::Wake) | None => {}
        }

        // Événements du backend → état + événements egui.
        while let Ok(ev) = rx_host.try_recv() {
            match ev {
                HostEvent::Configure { size, scale: s } => {
                    let (w, h, s) = (size.0 as f32, size.1 as f32, s.max(1.0));
                    if size_pts != egui::vec2(w, h) || scale != s {
                        size_pts = egui::vec2(w, h);
                        scale = s;
                        // Même arrondi que le backend (`wp_viewport` : taille logique entière ; buffer = round(logique × échelle)).
                        let (bw, bh) = buffer_size(size, s);
                        let px = [bw, bh];
                        match gpu_state.as_mut() {
                            Some(g) => {
                                g.config.width = px[0].max(1);
                                g.config.height = px[1].max(1);
                                g.surface.configure(&g.device, &g.config);
                            }
                            // 1re configure reçue : on peut enfin créer la surface wgpu.
                            None => gpu_state = Some(init_gpu(display, surface, px)?),
                        }
                    }
                }
                HostEvent::PointerMoved { x, y } => {
                    pointer = egui::pos2(x, y);
                    events.push(egui::Event::PointerMoved(pointer));
                }
                HostEvent::PointerLeft => events.push(egui::Event::PointerGone),
                HostEvent::Button { pressed, button: b } => events.push(egui::Event::PointerButton {
                    pos: pointer,
                    button: button(b),
                    pressed,
                    modifiers: modifiers(mods),
                }),
                HostEvent::Scroll { dx, dy } => events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(dx, dy),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: modifiers(mods),
                }),
                HostEvent::Modifiers(m) => {
                    mods = m;
                    // egui 0.37 reçoit l'état des modificateurs par événement (puis `i.modifiers` en découle).
                    events.push(egui::Event::ModifiersChanged(modifiers(m)));
                }

                HostEvent::Closed => return Ok(()),
            }
            dirty = true;
        }

        let due = repaint_at.is_some_and(|at| Instant::now() >= at);
        let Some(g) = gpu_state.as_mut() else { continue };
        if !(dirty || due) || size_pts.x < 1.0 || size_pts.y < 1.0 {
            continue;
        }
        dirty = false;
        repaint_at = None;

        // ── egui ──────────────────────────────────────────────────────────────────────────────
        ctx.set_pixels_per_point(scale);
        let mut viewport = egui::ViewportInfo::default();
        viewport.native_pixels_per_point = Some(scale);
        viewport.focused = Some(true);
        let raw = egui::RawInput {
            viewport_id: egui::ViewportId::ROOT,
            viewports: std::iter::once((egui::ViewportId::ROOT, viewport)).collect(),
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size_pts)),
            time: Some(start.elapsed().as_secs_f64()),
            events: std::mem::take(&mut events),
            focused: true,
            ..Default::default()
        };
        let info = FrameInfo { size_points: size_pts, pixels_per_point: scale };
        let mut out = ctx.run_ui(raw, |root_ui| ui(root_ui, &info));
        if let Some(v) = out.viewport_output.get(&egui::ViewportId::ROOT) {
            if v.repaint_delay != Duration::MAX {
                repaint_at = Some(Instant::now() + v.repaint_delay);
            }
        }
        // Curseur : egui le recalcule à chaque frame d'après ce qui est survolé ; on ne signale que les changements
        // (le backend mémorise le dernier choix et le rejoue à chaque entrée du pointeur).
        let wanted = cursor(out.platform_output.cursor_icon);
        if last_cursor != Some(wanted) {
            set_host_cursor(wanted);
            last_cursor = Some(wanted);
        }
        let jobs = ctx.tessellate(out.shapes, out.pixels_per_point);
        // egui ≥ 0.37 : `TexturesDelta` panique au `Drop` (debug) si ses deltas n'ont pas été consommés → on les prend.
        // Les libérations attendent une frame réellement présentée (elles survivent à une frame sautée).
        for (id, deltas) in std::mem::take(&mut out.textures_delta.set) {
            for delta in deltas {
                g.renderer.update_texture(&g.device, &g.queue, id, &delta);
            }
        }
        pending_free.extend(std::mem::take(&mut out.textures_delta.free));

        // ── wgpu ──────────────────────────────────────────────────────────────────────────────
        // wgpu 30 : get_current_texture retourne un enum CurrentSurfaceTexture, plus un Result.
        let frame = match g.surface.get_current_texture() {
            CurrentSurfaceTexture::Success(f) => f,
            CurrentSurfaceTexture::Suboptimal(f) => {
                // La texture est utilisable mais ne correspond plus à la surface : reconfigure pour la suite.
                g.surface.configure(&g.device, &g.config);
                f
            }
            CurrentSurfaceTexture::Outdated | CurrentSurfaceTexture::Lost => {
                g.surface.configure(&g.device, &g.config);
                dirty = true;
                continue;
            }
            CurrentSurfaceTexture::Timeout | CurrentSurfaceTexture::Occluded => {
                dirty = true;
                continue;
            }
            CurrentSurfaceTexture::Validation => {
                return Err(gpu("validation error sur get_current_texture"));
            }
        };

        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let screen = ScreenDescriptor { size_in_pixels: [g.config.width, g.config.height], pixels_per_point: scale };
        let mut encoder = g.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("dockcraft-host") });
        let extra = g.renderer.update_buffers(&g.device, &g.queue, &mut encoder, &jobs, &screen);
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
        g.queue.submit(extra.into_iter().chain(std::iter::once(encoder.finish())));
        g.queue.present(frame);
        for id in pending_free.drain(..) {
            g.renderer.free_texture(&id);
        }
    }
}