use super::App;
use crate::vfs::Input;
use anyhow::{Result, ensure};
use smithay::{
    backend::input::{Axis, AxisSource, ButtonState, KeyState},
    desktop::{WindowSurfaceType, utils::under_from_surface_tree},
    input::{
        keyboard::FilterResult,
        pointer::{AxisFrame, ButtonEvent, MotionEvent},
    },
    utils::SERIAL_COUNTER,
};

impl App {
    pub(super) fn release_input(&mut self, id: u64) -> Result<()> {
        self.window(id)?;
        if self.focused == Some(id) {
            self.release_keys();
        }
        if self.pointer_window == Some(id) {
            self.clear_pointer();
        }
        Ok(())
    }

    pub(super) fn release_keys(&mut self) {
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
    pub(super) fn clear_pointer(&mut self) {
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
    pub(super) fn input(&mut self, id: u64, input: Input) -> Result<()> {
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
}
