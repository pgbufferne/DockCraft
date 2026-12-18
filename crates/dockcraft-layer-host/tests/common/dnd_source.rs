//! Client Wayland de test qui joue la **source** d'un glisser-déposer : une fenêtre `xdg_toplevel` (`app_id = dnd-src`)
//! qui, au clic gauche, démarre un drag `text/uri-list` (action copie) et écrit la liste d'URI quand la cible la demande.
#![allow(dead_code)]
use std::{
    io::Write,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    data_device_manager::{
        DataDeviceManagerState, WritePipe,
        data_device::{DataDevice, DataDeviceHandler},
        data_offer::{DataOfferHandler, DragOffer},
        data_source::{DataSourceHandler, DragSource},
    },
    delegate_dispatch2, delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::EventLoop,
        calloop_wayland_source::WaylandSource,
        client::{
            Connection, QueueHandle,
            globals::registry_queue_init,
            protocol::{wl_data_device::WlDataDevice, wl_data_device_manager::DndAction, wl_data_source::WlDataSource, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
        },
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        pointer::{BTN_LEFT, PointerEvent, PointerEventKind, PointerHandler},
    },
    shell::{
        WaylandSurface,
        xdg::{
            XdgShell,
            window::{Window, WindowConfigure, WindowDecorations, WindowHandler},
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};

pub struct DndSource {
    stop: Arc<AtomicBool>,
    /// La source a écrit la liste d'URI (la cible a demandé les données).
    pub sent: Arc<AtomicBool>,
    /// `dnd_finished` reçu : la cible a fini et appelé `finish` (transfert complet).
    pub finished: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl DndSource {
    pub fn spawn(uri_list: String) -> Self {
        let (stop, sent, finished) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (s, se, f) = (stop.clone(), sent.clone(), finished.clone());
        let thread = std::thread::spawn(move || run(uri_list, s, se, f));
        Self { stop, sent, finished, thread: Some(thread) }
    }
}

impl Drop for DndSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Src {
    registry: RegistryState,
    seats: SeatState,
    outputs: OutputState,
    shm: Shm,
    compositor: CompositorState,
    ddm: DataDeviceManagerState,
    window: Window,
    pool: SlotPool,
    size: (u32, u32),
    configured: bool,
    data_device: Option<DataDevice>,
    pointer: Option<wl_pointer::WlPointer>,
    sources: Vec<DragSource>,
    uris: String,
    sent: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
}

fn run(uris: String, stop: Arc<AtomicBool>, sent: Arc<AtomicBool>, finished: Arc<AtomicBool>) {
    let conn = Connection::connect_to_env().expect("connexion source DnD");
    let (globals, queue) = registry_queue_init::<Src>(&conn).unwrap();
    let qh = queue.handle();
    let mut event_loop: EventLoop<Src> = EventLoop::try_new().unwrap();
    WaylandSource::new(conn.clone(), queue).insert(event_loop.handle()).unwrap();

    let compositor = CompositorState::bind(&globals, &qh).unwrap();
    let xdg = XdgShell::bind(&globals, &qh).unwrap();
    let shm = Shm::bind(&globals, &qh).unwrap();
    let window = xdg.create_window(compositor.create_surface(&qh), WindowDecorations::RequestServer, &qh);
    window.set_title("dnd source");
    window.set_app_id("dnd-src");
    window.commit();
    let pool = SlotPool::new(4 * 1920 * 1080, &shm).unwrap();
    let mut st = Src {
        registry: RegistryState::new(&globals),
        seats: SeatState::new(&globals, &qh),
        outputs: OutputState::new(&globals, &qh),
        shm,
        compositor,
        ddm: DataDeviceManagerState::bind(&globals, &qh).unwrap(),
        window,
        pool,
        size: (256, 256),
        configured: false,
        data_device: None,
        pointer: None,
        sources: Vec::new(),
        uris,
        sent,
        finished,
    };
    while !stop.load(Ordering::SeqCst) {
        if event_loop.dispatch(Some(Duration::from_millis(40)), &mut st).is_err() {
            break;
        }
    }
}

impl Src {
    fn draw(&mut self) {
        let (w, h) = self.size;
        let (buffer, canvas) = self.pool.create_buffer(w as i32, h as i32, w as i32 * 4, wl_shm::Format::Argb8888).expect("buffer");
        for px in canvas.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[200, 200, 40, 255]); // jaune, opaque
        }
        let surface = self.window.wl_surface();
        buffer.attach_to(surface).unwrap();
        surface.damage_buffer(0, 0, w as i32, h as i32);
        surface.commit();
    }
}

impl CompositorHandler for Src {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Src {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl WindowHandler for Src {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {}
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window, c: WindowConfigure, _: u32) {
        self.size = (c.new_size.0.map_or(self.size.0, |v| v.get()), c.new_size.1.map_or(self.size.1, |v| v.get()));
        if !self.configured {
            self.configured = true;
        }
        self.draw();
    }
}

impl SeatHandler for Src {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Pointer && self.pointer.is_none() {
            self.pointer = self.seats.get_pointer(qh, &seat).ok();
            self.data_device = Some(self.ddm.get_data_device(qh, &seat));
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, _: Capability) {}
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl PointerHandler for Src {
    fn pointer_frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            if let PointerEventKind::Press { button, serial, .. } = e.kind
                && button == BTN_LEFT
                && &e.surface == self.window.wl_surface()
                && let Some(dd) = &self.data_device
            {
                let source = self.ddm.create_drag_and_drop_source(qh, ["text/uri-list"], DndAction::Copy);
                source.start_drag(dd, self.window.wl_surface(), None, serial);
                self.sources.push(source);
            }
        }
    }
}

impl ShmHandler for Src {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl DataDeviceHandler for Src {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, _: f64, _: f64, _: &wl_surface::WlSurface) {}
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, _: f64, _: f64) {}
    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}
    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}
}

impl DataOfferHandler for Src {
    fn source_actions(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: DndAction) {}
    fn selected_action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: DndAction) {}
}

impl DataSourceHandler for Src {
    fn accept_mime(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: Option<String>) {}
    fn send_request(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, mime: String, pipe: WritePipe) {
        if mime == "text/uri-list" {
            let mut f = std::fs::File::from(std::os::fd::OwnedFd::from(pipe));
            let _ = f.write_all(self.uris.as_bytes());
            self.sent.store(true, Ordering::SeqCst); // `f` est fermé ici : la cible voit la fin du flux
        }
    }
    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}
    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}
    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {
        self.finished.store(true, Ordering::SeqCst);
    }
    fn action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: DndAction) {}
}

impl ProvidesRegistryState for Src {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_dispatch2!(Src);
delegate_registry!(Src);
