use super::App;
use crate::vfs::{FileSystem, Input, components};
use anyhow::{Result, bail, ensure};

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
