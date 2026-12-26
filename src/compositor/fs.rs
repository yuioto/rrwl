use super::App;
use crate::vfs::{FileSystem, Input, Metadata, components};
use anyhow::{Result, bail, ensure};

impl FileSystem for App {
    fn frame_size(&self, path: &str) -> Result<(u32, u32)> {
        let (width, height) = match components(path)?.as_slice() {
            ["output", "frame.rgba" | "frame.ppm"] => self.size,
            ["windows", id, "frame.rgba" | "frame.ppm"] => {
                let number: u64 = id.parse()?;
                let size = self.window(number)?.rect.size;
                (size.w, size.h)
            }
            _ => bail!("expected a frame path"),
        };
        Ok((width.try_into()?, height.try_into()?))
    }
    fn window_revision(&self) -> u64 {
        self.window_revision
    }
    fn stat(&mut self, path: &str) -> Result<Metadata> {
        let (id, directory, writable) = match components(path)?.as_slice() {
            [] => (0, true, false),
            ["ctl"] => (1, false, true),
            ["output"] => (2, true, false),
            ["output", "info"] => (3, false, false),
            ["output", "frame.ppm"] => (4, false, false),
            ["output", "frame.rgba"] => (6, false, false),
            ["windows"] => (5, true, false),
            ["windows", id] | ["windows", id, _] => {
                let number: u64 = id.parse()?;
                self.window(number)?;
                let offset = match components(path)?.as_slice() {
                    [_, _] => 0,
                    [_, _, "info"] => 1,
                    [_, _, "ctl"] => 2,
                    [_, _, "input"] => 3,
                    [_, _, "frame.ppm"] => 4,
                    [_, _, "frame.rgba"] => 5,
                    _ => bail!("file does not exist: {path}"),
                };
                let id = number
                    .checked_mul(8)
                    .and_then(|n| n.checked_add(8 + offset))
                    .ok_or_else(|| anyhow::anyhow!("window ID overflow"))?;
                (id, offset == 0, offset == 2 || offset == 3)
            }
            _ => bail!("file does not exist: {path}"),
        };
        let length = if directory || writable {
            0
        } else if path.ends_with("/frame.ppm") || path.ends_with("/frame.rgba") {
            let size = self.frame_size(path)?;
            if size.0 == 0 || size.1 == 0 {
                0
            } else if path.ends_with(".rgba") {
                size.0 as u64 * size.1 as u64 * 4
            } else {
                format!("P6\n{} {}\n255\n", size.0, size.1).len() as u64
                    + size.0 as u64 * size.1 as u64 * 3
            }
        } else {
            self.read(path)?.len() as u64
        };
        Ok(Metadata {
            id,
            directory,
            readable: !writable,
            writable,
            length,
        })
    }

    fn list(&self, path: &str) -> Result<Vec<String>> {
        let names: Vec<String> = match components(path)?.as_slice() {
            [] => ["ctl", "output", "windows"].map(String::from).to_vec(),
            ["output"] => ["info", "frame.ppm", "frame.rgba"]
                .map(String::from)
                .to_vec(),
            ["windows"] => self.windows.iter().map(|w| w.id.to_string()).collect(),
            ["windows", id] => {
                self.window(id.parse()?)?;
                ["info", "ctl", "input", "frame.ppm", "frame.rgba"]
                    .map(String::from)
                    .to_vec()
            }
            _ => bail!("not a directory: {path}"),
        };
        Ok(names)
    }
    fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        match components(path)?.as_slice() {
            ["output", "info"] => Ok(serde_json::to_vec(&serde_json::json!({
                "width": self.size.0, "height": self.size.1, "refresh_mhz": 60000,
                "wayland_display": self.display_name,
                "window_count": self.windows.len(),
                "next_window_id": self.next_id,
                "layout": if self.fullscreen {"fullscreen"}else{"tiling"},
                "renderer": match self.renderer {
                    super::render::Backend::Cpu(_) => "pixman",
                    super::render::Backend::Gpu(_) => "gles",
                }
            }))?),
            ["output", "frame.ppm"] => self.screenshot(None, false),
            ["output", "frame.rgba"] => self.screenshot(None, true),
            ["windows", id, file] => {
                let w = self.window(id.parse()?)?;
                match *file {
                    "info" => Ok(serde_json::to_vec(
                        &serde_json::json!({"id": w.id, "mapped": w.mapped, "title": w.metadata().0, "app_id": w.metadata().1, "x": w.rect.loc.x, "y": w.rect.loc.y, "width": w.rect.size.w, "height": w.rect.size.h, "focused": self.focused == Some(w.id)}),
                    )?),
                    "frame.ppm" | "frame.rgba" => {
                        ensure!(w.mapped, "window is not mapped");
                        let rect = w.rect;
                        self.screenshot(Some(rect), *file == "frame.rgba")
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
                    "release" => self.release_input(id),
                    "close" => {
                        self.window(id)?.surface.send_close();
                        Ok(())
                    }
                    _ => bail!("expected focus, release or close"),
                }
            }
            _ => bail!("not a writable file or unsupported command: {path}"),
        }
    }
}
