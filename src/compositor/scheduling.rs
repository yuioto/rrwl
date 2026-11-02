//! Frame deadlines are independent of filesystem and Wayland I/O readiness.
use super::App;
use anyhow::Result;
use smithay::{
    desktop::utils::send_frames_surface_tree,
    reexports::calloop::{
        LoopHandle, RegistrationToken,
        timer::{TimeoutAction, Timer},
    },
    wayland::compositor::{SurfaceAttributes, TraversalAction, with_surface_tree_downward},
};
use std::time::{Duration, Instant};

pub(super) struct Frames {
    timer: Option<RegistrationToken>,
    next: Instant,
    interval: Duration,
}
impl Frames {
    pub(super) fn new() -> Self {
        let interval = Duration::from_nanos(1_000_000_000 / 60);
        Self {
            timer: None,
            next: Instant::now() + interval,
            interval,
        }
    }
    pub(super) fn update(
        &mut self,
        app: &App,
        handle: &LoopHandle<'static, bool>,
        due: bool,
    ) -> Result<()> {
        if due {
            self.timer = None;
            for window in app.windows.iter().filter(|w| w.mapped) {
                send_frames_surface_tree(
                    window.surface.wl_surface(),
                    &app.output,
                    app.start.elapsed(),
                    None,
                    |_, _| Some(app.output.clone()),
                );
            }
        }
        let mut pending = false;
        for window in app.windows.iter().filter(|w| w.mapped) {
            with_surface_tree_downward(
                window.surface.wl_surface(),
                (),
                |_, _, &()| TraversalAction::DoChildren(()),
                |_, states, &()| {
                    pending |= !states
                        .cached_state
                        .get::<SurfaceAttributes>()
                        .current()
                        .frame_callbacks
                        .is_empty();
                },
                |_, _, &()| true,
            );
        }
        if !pending {
            if let Some(token) = self.timer.take() {
                handle.remove(token);
            }
        } else if self.timer.is_none() {
            let now = Instant::now();
            if self.next <= now {
                // Keep the phase, skipping missed frames rather than emitting a burst.
                let remainder = now.duration_since(self.next).as_nanos() % self.interval.as_nanos();
                self.next = now + self.interval - Duration::from_nanos(remainder as u64);
            }
            self.timer = Some(
                handle
                    .insert_source(Timer::from_deadline(self.next), |_, _, due| {
                        *due = true;
                        TimeoutAction::Drop
                    })
                    .map_err(|e| e.error)?,
            );
        }
        Ok(())
    }
}
