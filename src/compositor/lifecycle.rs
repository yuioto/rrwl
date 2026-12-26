use super::{App, Window};
use anyhow::{Result, ensure};
use smithay::{
    backend::renderer::utils::with_renderer_surface_state,
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::protocol::wl_surface::WlSurface,
    },
    utils::{Rectangle, SERIAL_COUNTER},
};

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
    pub(super) fn update_mapping(&mut self, surface: &WlSurface) {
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
            if (self.fullscreen && count != 0) || count >= self.size.0 as usize {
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
                if self.fullscreen {
                    state.size = Some(self.size.into());
                    state.states.set(xdg_toplevel::State::Fullscreen);
                } else {
                    state.size = Some(((self.size.0 / count as i32).max(1), self.size.1).into());
                }
                state.states.unset(xdg_toplevel::State::Activated);
            });
            self.windows[index].surface.send_configure();
        }
    }
    pub(super) fn unmap(&mut self, index: usize) {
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
    pub(super) fn retile(&mut self) {
        self.window_revision += 1;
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
                if self.fullscreen {
                    state.states.set(xdg_toplevel::State::Fullscreen);
                } else {
                    state.states.set(xdg_toplevel::State::TiledLeft);
                    state.states.set(xdg_toplevel::State::TiledRight);
                    state.states.set(xdg_toplevel::State::TiledTop);
                    state.states.set(xdg_toplevel::State::TiledBottom);
                }
                if Some(w.id) == self.focused {
                    state.states.set(xdg_toplevel::State::Activated);
                } else {
                    state.states.unset(xdg_toplevel::State::Activated);
                }
            });
            w.surface.send_pending_configure();
        }
    }
    pub(super) fn window(&self, id: u64) -> Result<&Window> {
        self.windows
            .iter()
            .find(|w| w.id == id)
            .ok_or_else(|| anyhow::anyhow!("window {id} does not exist"))
    }
    pub(super) fn focus(&mut self, id: u64) -> Result<()> {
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
