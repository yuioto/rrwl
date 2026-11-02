// SPDX-License-Identifier: MIT OR Apache-2.0
/*
 * rrwl is offered under MIT OR Apache-2.0; see the repository license files.
 * Protocol handler scaffolding was adapted from Smithay 0.7.0's
 * examples/minimal.rs. Its original MIT notice is retained below and must
 * accompany distributions under either project license. This does not
 * represent an Apache-2.0 grant from the original Smithay authors.
 *
 * MIT License
 *
 * Copyright (c) 2017 Victor Berger and Victoria Brekenfeld
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy
 * of this software and associated documentation files (the "Software"), to deal
 * in the Software without restriction, including without limitation the rights
 * to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 * copies of the Software, and to permit persons to whom the Software is
 * furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in all
 * copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
 * AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
 * SOFTWARE.
 */

use crate::{
    transport,
    vfs::{FileSystem, Input, components},
};
use anyhow::{Result, bail, ensure};
use smithay::{
    backend::{
        allocator::Fourcc,
        input::{Axis, AxisSource, ButtonState, KeyState},
        renderer::{
            Bind, Color32F, ExportMem, Frame, Offscreen, Renderer,
            element::{
                Kind,
                surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
                utils::CropRenderElement,
            },
            pixman::PixmanRenderer,
            utils::{draw_render_elements, on_commit_buffer_handler, with_renderer_surface_state},
        },
    },
    delegate_compositor, delegate_data_device, delegate_output, delegate_seat, delegate_shm,
    delegate_xdg_shell,
    desktop::{
        WindowSurfaceType,
        utils::{send_frames_surface_tree, under_from_surface_tree},
    },
    input::{
        Seat, SeatHandler, SeatState,
        keyboard::FilterResult,
        pointer::{AxisFrame, ButtonEvent, MotionEvent},
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{self, Display, protocol::wl_seat},
    },
    utils::{Rectangle, SERIAL_COUNTER, Serial, Transform},
    wayland::{
        buffer::BufferHandler,
        compositor::{CompositorClientState, CompositorHandler, CompositorState, with_states},
        output::OutputHandler,
        selection::{
            SelectionHandler,
            data_device::{
                ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
            },
        },
        shell::xdg::{
            PopupSurface, PositionerState, SurfaceCachedState, ToplevelSurface, XdgShellHandler,
            XdgShellState, XdgToplevelSurfaceData,
        },
        shm::{ShmHandler, ShmState},
    },
};
use std::{
    collections::BTreeSet,
    os::{
        fd::OwnedFd,
        unix::fs::{DirBuilderExt, MetadataExt},
    },
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use wayland_server::{
    Client, ListeningSocket,
    backend::{ClientData, ClientId, DisconnectReason},
    protocol::{wl_buffer, wl_surface::WlSurface},
};

impl BufferHandler for App {
    fn buffer_destroyed(&mut self, _: &wl_buffer::WlBuffer) {}
}
impl OutputHandler for App {}
delegate_output!(App);

impl SelectionHandler for App {
    type SelectionUserData = ();
}

impl DataDeviceHandler for App {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl ClientDndGrabHandler for App {}
impl ServerDndGrabHandler for App {
    fn send(&mut self, _mime_type: String, _fd: OwnedFd, _seat: Seat<Self>) {}
}

impl CompositorHandler for App {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().compositor_state
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        self.update_mapping(surface);
    }
}

impl ShmHandler for App {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl SeatHandler for App {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, _seat: &Seat<Self>, _focused: Option<&WlSurface>) {}
    fn cursor_image(
        &mut self,
        _seat: &Seat<Self>,
        _image: smithay::input::pointer::CursorImageStatus,
    ) {
    }
}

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
    compositor_state: CompositorState,
    xdg_shell_state: XdgShellState,
    shm_state: ShmState,
    seat_state: SeatState<Self>,
    data_device_state: DataDeviceState,
    seat: Seat<Self>,
    output: Output,
    windows: Vec<Window>,
    next_id: u64,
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
impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}

    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

// Macros used to delegate protocol handling to types in the app state.
delegate_xdg_shell!(App);
delegate_compositor!(App);
delegate_shm!(App);
delegate_seat!(App);
delegate_data_device!(App);

impl XdgShellHandler for App {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }
    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let id = self.next_id;
        self.next_id += 1;
        self.windows.push(Window {
            id,
            surface,
            rect: Rectangle::default(),
            mapped: false,
        });
    }
    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let Some(index) = self.windows.iter().position(|w| w.surface == surface) else {
            return;
        };
        self.unmap(index);
        self.windows.remove(index);
    }
    // The minimal desktop explicitly dismisses popups instead of leaving clients waiting.
    fn new_popup(&mut self, surface: PopupSurface, _: PositionerState) {
        surface.send_popup_done();
    }
    fn grab(&mut self, _: PopupSurface, _: wl_seat::WlSeat, _: Serial) {}
    fn reposition_request(&mut self, surface: PopupSurface, _: PositionerState, _: u32) {
        surface.send_popup_done();
    }
}

fn tiles(width: i32, height: i32, count: usize) -> Vec<Rectangle<i32, smithay::utils::Logical>> {
    (0..count)
        .map(|i| {
            let x = (i as i64 * width as i64 / count as i64) as i32;
            let end = ((i + 1) as i64 * width as i64 / count as i64) as i32;
            Rectangle::new((x, 0).into(), ((end - x).max(1), height).into())
        })
        .collect()
}

impl App {
    fn update_mapping(&mut self, surface: &WlSurface) {
        let Some(index) = self
            .windows
            .iter()
            .position(|w| w.surface.wl_surface() == surface)
        else {
            return;
        };
        let has_buffer =
            with_renderer_surface_state(surface, |state| state.buffer().is_some()).unwrap_or(false);
        if self.windows[index].mapped && !has_buffer {
            self.unmap(index);
            // Remapping requires a new bufferless commit/configure handshake.
            return;
        }
        if !self.windows[index].mapped && has_buffer {
            let count = self.windows.iter().filter(|w| w.mapped).count();
            if count >= self.size.0 as usize {
                self.windows[index].surface.send_close();
                return;
            }
            self.windows[index].mapped = true;
            self.output.enter(surface);
            self.focus(self.windows[index].id)
                .expect("mapped window exists");
            self.retile();
        } else if !has_buffer && !self.windows[index].surface.is_initial_configure_sent() {
            let count = self.windows.iter().filter(|w| w.mapped).count() + 1;
            self.windows[index].surface.with_pending_state(|state| {
                state.size = Some(((self.size.0 / count as i32).max(1), self.size.1).into());
                state.states.unset(xdg_toplevel::State::Activated);
            });
            self.windows[index].surface.send_configure();
        }
    }
    fn unmap(&mut self, index: usize) {
        let window = &mut self.windows[index];
        if !window.mapped {
            return;
        }
        window.mapped = false;
        window.rect = Rectangle::default();
        self.output.leave(window.surface.wl_surface());
        let id = window.id;
        if self.pointer_window == Some(id) {
            self.clear_pointer();
        }
        if self.focused == Some(id) {
            self.release_keys();
            self.focused = None;
            if let Some(next) = self.windows.iter().rev().find(|w| w.mapped).map(|w| w.id) {
                self.focus(next).expect("mapped window exists");
            } else {
                self.seat.get_keyboard().unwrap().set_focus(
                    self,
                    None,
                    SERIAL_COUNTER.next_serial(),
                );
            }
        }
        self.retile();
    }
    fn retile(&mut self) {
        let count = self.windows.iter().filter(|w| w.mapped).count();
        let rects = tiles(self.size.0, self.size.1, count);
        let layout_changed = self
            .windows
            .iter()
            .filter(|w| w.mapped)
            .zip(&rects)
            .any(|(w, rect)| w.rect != *rect);
        if layout_changed {
            self.clear_pointer();
        }
        for (w, rect) in self.windows.iter_mut().filter(|w| w.mapped).zip(rects) {
            w.rect = rect;
            w.surface.with_pending_state(|state| {
                state.size = Some(rect.size);
                state.states.set(xdg_toplevel::State::TiledLeft);
                state.states.set(xdg_toplevel::State::TiledRight);
                state.states.set(xdg_toplevel::State::TiledTop);
                state.states.set(xdg_toplevel::State::TiledBottom);
                if Some(w.id) == self.focused {
                    state.states.set(xdg_toplevel::State::Activated);
                } else {
                    state.states.unset(xdg_toplevel::State::Activated);
                }
            });
            w.surface.send_pending_configure();
        }
    }
    fn window(&self, id: u64) -> Result<&Window> {
        self.windows
            .iter()
            .find(|w| w.id == id)
            .ok_or_else(|| anyhow::anyhow!("window {id} does not exist"))
    }
    fn focus(&mut self, id: u64) -> Result<()> {
        ensure!(self.window(id)?.mapped, "window {id} is not mapped");
        let surface = self.window(id)?.surface.wl_surface().clone();
        let changed = self.focused != Some(id);
        if changed {
            self.release_keys();
        }
        self.focused = Some(id);
        self.seat.get_keyboard().unwrap().set_focus(
            self,
            Some(surface),
            SERIAL_COUNTER.next_serial(),
        );
        if changed {
            self.retile();
        }
        Ok(())
    }
    fn release_keys(&mut self) {
        let keyboard = self.seat.get_keyboard().unwrap();
        let time = self.start.elapsed().as_millis() as u32;
        for code in keyboard.pressed_keys() {
            keyboard.input::<(), _>(
                self,
                code,
                KeyState::Released,
                SERIAL_COUNTER.next_serial(),
                time,
                |_, _, _| FilterResult::Forward,
            );
        }
    }
    fn clear_pointer(&mut self) {
        let pointer = self.seat.get_pointer().unwrap();
        let time = self.start.elapsed().as_millis() as u32;
        for button in std::mem::take(&mut self.pressed_buttons) {
            pointer.button(
                self,
                &ButtonEvent {
                    serial: SERIAL_COUNTER.next_serial(),
                    time,
                    button,
                    state: ButtonState::Released,
                },
            );
        }
        pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), time);
        pointer.motion(
            self,
            None,
            &MotionEvent {
                location: pointer.current_location(),
                serial: SERIAL_COUNTER.next_serial(),
                time,
            },
        );
        pointer.frame(self);
        self.pointer_window = None;
    }
    fn input(&mut self, id: u64, input: Input) -> Result<()> {
        let w = self.window(id)?;
        ensure!(w.mapped, "window {id} is not mapped");
        let surface = w.surface.wl_surface().clone();
        let rect = w.rect;
        let origin = w.origin();
        if let Input::Motion(x, y) = input {
            ensure!(
                x >= 0.0 && y >= 0.0 && x < rect.size.w as f64 && y < rect.size.h as f64,
                "motion outside window tile"
            );
        }
        let time = self.start.elapsed().as_millis() as u32;
        let serial = SERIAL_COUNTER.next_serial();
        let pointer = self.seat.get_pointer().unwrap();
        match input {
            Input::Key(code, down) => {
                let keyboard = self.seat.get_keyboard().unwrap();
                let pressed = keyboard.pressed_keys().contains(&(code + 8).into());
                if down {
                    ensure!(
                        self.focused != Some(id) || !pressed,
                        "key is already pressed"
                    );
                    self.focus(id)?;
                } else {
                    ensure!(
                        self.focused == Some(id) && pressed,
                        "key is not pressed in this window"
                    );
                }
                self.seat.get_keyboard().unwrap().input::<(), _>(
                    self,
                    (code + 8).into(),
                    if down {
                        KeyState::Pressed
                    } else {
                        KeyState::Released
                    },
                    serial,
                    time,
                    |_, _, _| FilterResult::Forward,
                );
            }
            Input::Motion(x, y) => {
                ensure!(
                    self.pressed_buttons.is_empty() || self.pointer_window == Some(id),
                    "release pointer buttons before moving to another window"
                );
                let location = (rect.loc.x as f64 + x, rect.loc.y as f64 + y).into();
                let hit =
                    under_from_surface_tree(&surface, location, origin, WindowSurfaceType::ALL)
                        .map(|(s, p)| (s, p.to_f64()));
                // During an implicit grab, motion remains owned by the pressed window.
                if self.pressed_buttons.is_empty() {
                    self.pointer_window = hit.as_ref().map(|_| id);
                }
                pointer.motion(
                    self,
                    hit,
                    &MotionEvent {
                        location,
                        serial,
                        time,
                    },
                );
                pointer.frame(self);
            }
            Input::Button(code, down) => {
                ensure!(
                    self.pointer_window == Some(id) && pointer.current_focus().is_some(),
                    "move pointer to this window before sending buttons"
                );
                if down {
                    ensure!(
                        !self.pressed_buttons.contains(&code),
                        "button is already pressed"
                    );
                    self.focus(id)?;
                    self.pressed_buttons.insert(code);
                } else {
                    ensure!(self.pressed_buttons.remove(&code), "button is not pressed");
                }
                pointer.button(
                    self,
                    &ButtonEvent {
                        serial,
                        time,
                        button: code,
                        state: if down {
                            ButtonState::Pressed
                        } else {
                            ButtonState::Released
                        },
                    },
                );
                pointer.frame(self);
            }
            Input::Scroll(x, y) => {
                ensure!(
                    self.pointer_window == Some(id) && pointer.current_focus().is_some(),
                    "move pointer to this window before scrolling"
                );
                pointer.axis(
                    self,
                    AxisFrame::new(time)
                        .source(AxisSource::Continuous)
                        .value(Axis::Horizontal, x)
                        .value(Axis::Vertical, y),
                );
                pointer.frame(self);
            }
        }
        Ok(())
    }
    fn screenshot(
        &mut self,
        crop: Option<Rectangle<i32, smithay::utils::Logical>>,
    ) -> Result<Vec<u8>> {
        let size = self.size.into();
        let mut image = self.renderer.create_buffer(Fourcc::Argb8888, size)?;
        let mut target = self.renderer.bind(&mut image)?;
        let elements = self
            .windows
            .iter()
            .rev()
            .filter(|w| w.mapped)
            .flat_map(|w| {
                let elements: Vec<WaylandSurfaceRenderElement<PixmanRenderer>> =
                    render_elements_from_surface_tree(
                        &mut self.renderer,
                        w.surface.wl_surface(),
                        w.origin().to_physical_precise_round(1.0),
                        1.0,
                        1.0,
                        Kind::Unspecified,
                    );
                elements.into_iter().filter_map(|e| {
                    CropRenderElement::from_element(e, 1.0, w.rect.to_physical_precise_round(1.0))
                })
            })
            .collect::<Vec<_>>();
        let damage = Rectangle::from_size(self.size.into());
        let mut frame = self
            .renderer
            .render(&mut target, self.size.into(), Transform::Normal)?;
        frame.clear(Color32F::new(0.08, 0.08, 0.08, 1.0), &[damage])?;
        draw_render_elements(&mut frame, 1.0, &elements, &[damage])?;
        frame.finish()?.wait()?;
        let region = crop
            .map(|r| Rectangle::new((r.loc.x, r.loc.y).into(), (r.size.w, r.size.h).into()))
            .unwrap_or(Rectangle::from_size(size));
        let mapping = self
            .renderer
            .copy_framebuffer(&target, region, Fourcc::Abgr8888)?;
        let bytes = self.renderer.map_texture(&mapping)?;
        let mut ppm = format!("P6\n{} {}\n255\n", region.size.w, region.size.h).into_bytes();
        for pixel in bytes.as_chunks::<4>().0 {
            #[cfg(target_endian = "little")]
            ppm.extend_from_slice(&pixel[..3]);
            #[cfg(target_endian = "big")]
            ppm.extend_from_slice(&[pixel[3], pixel[2], pixel[1]]);
        }
        Ok(ppm)
    }
}

impl FileSystem for App {
    fn list(&self, path: &str) -> Result<Vec<String>> {
        let names: Vec<String> = match components(path)?.as_slice() {
            [] => ["ctl", "output", "windows"].map(String::from).to_vec(),
            ["output"] => ["info", "frame.ppm"].map(String::from).to_vec(),
            ["windows"] => self.windows.iter().map(|w| w.id.to_string()).collect(),
            ["windows", id] => {
                self.window(id.parse()?)?;
                ["info", "ctl", "input", "frame.ppm"]
                    .map(String::from)
                    .to_vec()
            }
            _ => bail!("not a directory: {path}"),
        };
        Ok(names)
    }
    fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        match components(path)?.as_slice() {
            ["output", "info"] => Ok(serde_json::to_vec(
                &serde_json::json!({"width": self.size.0, "height": self.size.1, "refresh_mhz": 60000, "wayland_display": "wayland-rrwl"}),
            )?),
            ["output", "frame.ppm"] => self.screenshot(None),
            ["windows", id, file] => {
                let w = self.window(id.parse()?)?;
                match *file {
                    "info" => Ok(serde_json::to_vec(
                        &serde_json::json!({"id": w.id, "mapped": w.mapped, "title": w.metadata().0, "app_id": w.metadata().1, "x": w.rect.loc.x, "y": w.rect.loc.y, "width": w.rect.size.w, "height": w.rect.size.h, "focused": self.focused == Some(w.id)}),
                    )?),
                    "frame.ppm" => {
                        ensure!(w.mapped, "window is not mapped");
                        let rect = w.rect;
                        self.screenshot(Some(rect))
                    }
                    _ => bail!("not a readable file: {path}"),
                }
            }
            _ => bail!("not a readable file: {path}"),
        }
    }
    fn write(&mut self, path: &str, data: &str) -> Result<()> {
        match components(path)?.as_slice() {
            ["ctl"] if data.trim() == "quit" => {
                self.running = false;
                Ok(())
            }
            ["windows", id, "input"] => self.input(id.parse()?, Input::parse(data)?),
            ["windows", id, "ctl"] => {
                let id = id.parse()?;
                match data.trim() {
                    "focus" => self.focus(id),
                    "close" => {
                        self.window(id)?.surface.send_close();
                        Ok(())
                    }
                    _ => bail!("expected focus or close"),
                }
            }
            _ => bail!("not a writable file or unsupported command: {path}"),
        }
    }
}

pub fn run(runtime: &Path, socket: &Path, width: i32, height: i32) -> Result<()> {
    ensure!(
        (1..=4096).contains(&width) && (1..=4096).contains(&height),
        "output dimensions must be between 1 and 4096"
    );
    let interrupted = Arc::new(std::sync::atomic::AtomicBool::new(false));
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register(signal, interrupted.clone())?;
    }
    let private = runtime.join("rrwl");
    match std::fs::DirBuilder::new().mode(0o700).create(&private) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    let meta = std::fs::symlink_metadata(&private)?;
    ensure!(
        meta.is_dir()
            && meta.mode() & 0o077 == 0
            && meta.uid() == std::fs::metadata(runtime)?.uid(),
        "rrwl runtime directory must be private and owned by runtime owner"
    );
    let mut control = transport::Server::bind(socket)?;
    let mut display = Display::<App>::new()?;
    let mut dh = display.handle();
    let listener = ListeningSocket::bind("wayland-rrwl")?;
    let output = Output::new(
        "headless-0".into(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "rrwl".into(),
            model: "headless".into(),
        },
    );
    output.create_global::<App>(&dh);
    let mode = Mode {
        size: (width, height).into(),
        refresh: 60000,
    };
    output.change_current_state(
        Some(mode),
        Some(Transform::Normal),
        None,
        Some((0, 0).into()),
    );
    output.set_preferred(mode);
    let mut seat_state = SeatState::new();
    let mut seat = seat_state.new_wl_seat(&dh, "filesystem");
    seat.add_keyboard(Default::default(), 200, 25)?;
    seat.add_pointer();
    let mut app = App {
        compositor_state: CompositorState::new::<App>(&dh),
        xdg_shell_state: XdgShellState::new::<App>(&dh),
        shm_state: ShmState::new::<App>(&dh, vec![]),
        data_device_state: DataDeviceState::new::<App>(&dh),
        seat_state,
        seat,
        output,
        windows: vec![],
        next_id: 1,
        focused: None,
        pointer_window: None,
        pressed_buttons: BTreeSet::new(),
        size: (width, height),
        start: Instant::now(),
        running: true,
        renderer: PixmanRenderer::new()?,
    };
    eprintln!(
        "WAYLAND_DISPLAY=wayland-rrwl; RRWL_SOCKET={}",
        socket.display()
    );
    while app.running && !interrupted.load(std::sync::atomic::Ordering::Relaxed) {
        for _ in 0..32 {
            let Some(stream) = listener.accept()? else {
                break;
            };
            dh.insert_client(stream, Arc::new(ClientState::default()))?;
        }
        display.dispatch_clients(&mut app)?;
        control.poll(&mut app)?;
        let frame_time = app.start.elapsed();
        for window in app.windows.iter().filter(|w| w.mapped) {
            // Every managed surface belongs to the single virtual output.
            send_frames_surface_tree(
                window.surface.wl_surface(),
                &app.output,
                frame_time,
                None,
                |_, _| Some(app.output.clone()),
            );
        }
        display.flush_clients()?;
        std::thread::sleep(Duration::from_millis(16));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tiles_cover_output_without_gaps() {
        for n in 1..20 {
            let rects = tiles(1280, 720, n);
            assert_eq!(rects.first().unwrap().loc.x, 0);
            assert_eq!(
                (rects.last().unwrap().loc.x + rects.last().unwrap().size.w),
                1280
            );
            for pair in rects.windows(2) {
                assert_eq!((pair[0].loc.x + pair[0].size.w), pair[1].loc.x);
            }
        }
        assert!(tiles(1280, 720, 0).is_empty());
    }
}
