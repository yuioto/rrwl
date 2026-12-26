use smithay::{
    backend::renderer::pixman::PixmanRenderer,
    input::{Seat, SeatState},
    output::Output,
    utils::Rectangle,
    wayland::{
        compositor::{CompositorClientState, CompositorState, with_states},
        dmabuf::DmabufState,
        selection::data_device::DataDeviceState,
        shell::xdg::{SurfaceCachedState, ToplevelSurface, XdgShellState, XdgToplevelSurfaceData},
        shm::ShmState,
    },
};
use std::{collections::BTreeSet, time::Instant};

mod dmabuf;
mod fs;
mod input;
mod lifecycle;
mod protocol;
mod render;
mod runtime;
mod scheduling;

pub use runtime::{instance_name, run};

struct Window {
    id: u64,
    surface: ToplevelSurface,
    rect: Rectangle<i32, smithay::utils::Logical>,
    mapped: bool,
}
impl Window {
    fn origin(&self) -> smithay::utils::Point<i32, smithay::utils::Logical> {
        let offset = with_states(self.surface.wl_surface(), |states| {
            states
                .cached_state
                .get::<SurfaceCachedState>()
                .current()
                .geometry
                .map(|g| g.loc)
                .unwrap_or_default()
        });
        self.rect.loc - offset
    }
    fn metadata(&self) -> (Option<String>, Option<String>) {
        with_states(self.surface.wl_surface(), |states| {
            let attributes = states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .unwrap()
                .lock()
                .unwrap();
            (attributes.title.clone(), attributes.app_id.clone())
        })
    }
}

struct App {
    fullscreen: bool,
    display_name: String,
    compositor_state: CompositorState,
    xdg_shell_state: XdgShellState,
    shm_state: ShmState,
    dmabuf_state: DmabufState,
    seat_state: SeatState<Self>,
    data_device_state: DataDeviceState,
    seat: Seat<Self>,
    output: Output,
    windows: Vec<Window>,
    next_id: u64,
    window_revision: u64,
    focused: Option<u64>,
    pointer_window: Option<u64>,
    pressed_buttons: BTreeSet<u32>,
    size: (i32, i32),
    start: Instant,
    running: bool,
    renderer: PixmanRenderer,
}

#[derive(Default)]
struct ClientState {
    compositor_state: CompositorClientState,
}
