use std::{io::Write, os::fd::AsFd};
use wayland_client::{
    Connection, Dispatch, QueueHandle, delegate_noop,
    protocol::{
        wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_pointer, wl_registry, wl_seat,
        wl_shm, wl_shm_pool, wl_surface,
    },
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};

#[derive(Default)]
pub(crate) struct State {
    pub(crate) viewporter: Option<wp_viewporter::WpViewporter>,
    pub(crate) compositor: Option<wl_compositor::WlCompositor>,
    pub(crate) shm: Option<wl_shm::WlShm>,
    pub(crate) dmabuf: bool,
    pub(crate) wm: Option<xdg_wm_base::XdgWmBase>,
    pub(crate) surfaces: Vec<wl_surface::WlSurface>,
    pub(crate) sizes: Vec<(i32, i32)>,
    pub(crate) keys: Vec<(u32, wl_keyboard::KeyState)>,
    pub(crate) motions: usize,
    pub(crate) buttons: usize,
    pub(crate) axes: usize,
    pub(crate) frames: usize,
    pub(crate) closes: usize,
    pub(crate) entered_keys: Vec<Vec<u8>>,
    pub(crate) depressed_modifiers: u32,
    pub(crate) button_releases: usize,
    pub(crate) pointer_leaves: usize,
    pub(crate) paused: std::collections::HashSet<usize>,
}
impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        s: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => s.compositor = Some(registry.bind(name, version.min(4), qh, ())),
                "wp_viewporter" => s.viewporter = Some(registry.bind(name, 1, qh, ())),
                "wl_shm" => s.shm = Some(registry.bind(name, 1, qh, ())),
                "zwp_linux_dmabuf_v1" => s.dmabuf = true,
                "xdg_wm_base" => s.wm = Some(registry.bind(name, version.min(6), qh, ())),
                "wl_seat" => {
                    let seat: wl_seat::WlSeat = registry.bind(name, version.min(7), qh, ());
                    seat.get_keyboard(qh, ());
                    seat.get_pointer(qh, ());
                }
                _ => (),
            }
        }
    }
}
impl Dispatch<xdg_wm_base::XdgWmBase, ()> for State {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel, usize> for State {
    fn event(
        s: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        i: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => s.sizes[*i] = (width, height),
            xdg_toplevel::Event::Close => s.closes += 1,
            _ => (),
        }
    }
}
impl Dispatch<xdg_surface::XdgSurface, usize> for State {
    fn event(
        s: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        i: &usize,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            if s.paused.contains(i) {
                return;
            }
            let (w, h) = s.sizes[*i];
            assert!(w > 0 && h > 0);
            let color: u32 = if *i == 0 { 0xffff0000 } else { 0xff00ff00 };
            let mut file = tempfile::tempfile().unwrap();
            // A border outside xdg window geometry must not leak into the tile.
            let (bw, bh) = (w + 4, h + 4);
            let mut pixels = Vec::new();
            for y in 0..bh {
                for x in 0..bw {
                    let pixel: u32 =
                        if *i == 1 && x >= 2 && x < w + 2 && (h - 2..h + 2).contains(&y) {
                            // The lower edge distinguishes upright and inverted readback.
                            0xffff8000
                        } else if x >= 2 && x < w + 2 && y >= 2 && y < h + 2 {
                            color
                        } else {
                            0xff0000ff
                        };
                    pixels.extend_from_slice(&pixel.to_ne_bytes());
                }
            }
            file.write_all(&pixels).unwrap();
            xdg.set_window_geometry(2, 2, w, h);
            let pool = s
                .shm
                .as_ref()
                .unwrap()
                .create_pool(file.as_fd(), bw * bh * 4, qh, ());
            let buffer = pool.create_buffer(0, bw, bh, bw * 4, wl_shm::Format::Argb8888, qh, ());
            s.surfaces[*i].attach(Some(&buffer), 0, 0);
            s.surfaces[*i].damage_buffer(0, 0, bw, bh);
            s.surfaces[*i].commit();
            pool.destroy();
        }
    }
}
impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(
        s: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Key {
                key,
                state: wayland_client::WEnum::Value(state),
                ..
            } => s.keys.push((key, state)),
            wl_keyboard::Event::Enter { keys, .. } => s.entered_keys.push(keys),
            wl_keyboard::Event::Modifiers { mods_depressed, .. } => {
                s.depressed_modifiers = mods_depressed
            }
            _ => (),
        }
    }
}
impl Dispatch<wl_pointer::WlPointer, ()> for State {
    fn event(
        s: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Motion { .. } => s.motions += 1,
            wl_pointer::Event::Button { state, .. } => {
                s.buttons += 1;
                if state == wayland_client::WEnum::Value(wl_pointer::ButtonState::Released) {
                    s.button_releases += 1;
                }
            }
            wl_pointer::Event::Leave { .. } => s.pointer_leaves += 1,
            wl_pointer::Event::Axis { .. } => s.axes += 1,
            _ => (),
        }
    }
}
impl Dispatch<wl_callback::WlCallback, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.frames += 1;
        }
    }
}
impl Dispatch<wl_buffer::WlBuffer, ()> for State {
    fn event(
        _: &mut Self,
        b: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            b.destroy();
        }
    }
}
delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ignore wp_viewporter::WpViewporter);
delegate_noop!(State: ignore wp_viewport::WpViewport);
