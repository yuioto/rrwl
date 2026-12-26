//! Transport-independent namespace. Adapters never receive compositor internals.
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    List { path: String },
    Read { path: String },
    Write { path: String, data: String },
    Guard { window: u64 },
    Watch,
    Stream { path: String, fps: u32 },
}

/// Stable identity and permissions within one server lifetime.
#[derive(Clone, Debug)]
pub struct Metadata {
    pub id: u64,
    pub directory: bool,
    pub readable: bool,
    pub writable: bool,
    pub length: u64,
}

pub trait FileSystem {
    fn frame_size(&self, _path: &str) -> Result<(u32, u32)> {
        bail!("frames unavailable")
    }
    fn window_revision(&self) -> u64 {
        0
    }
    fn stat(&mut self, path: &str) -> Result<Metadata>;
    fn list(&self, path: &str) -> Result<Vec<String>>;
    fn read(&mut self, path: &str) -> Result<Vec<u8>>;
    fn write(&mut self, path: &str, data: &str) -> Result<()>;
    fn execute(&mut self, request: Request) -> Result<Vec<u8>> {
        match request {
            Request::Watch | Request::Stream { .. } | Request::Guard { .. } => {
                bail!("subscription requires a persistent connection")
            }
            Request::List { path } => {
                Ok(format!("{}\n", self.list(&path)?.join("\n")).into_bytes())
            }
            Request::Read { path } => self.read(&path),
            Request::Write { path, data } => {
                self.write(&path, &data)?;
                Ok(Vec::new())
            }
        }
    }
}

pub fn components(path: &str) -> Result<Vec<&str>> {
    ensure!(path.starts_with('/'), "path must be absolute");
    if path == "/" {
        return Ok(vec![]);
    }
    let parts: Vec<_> = path.split('/').skip(1).collect();
    ensure!(
        parts
            .iter()
            .all(|p| !p.is_empty() && *p != "." && *p != ".."),
        "non-canonical path"
    );
    if let ["windows", id, ..] = parts.as_slice() {
        ensure!(
            id.parse::<u64>()?.to_string() == *id,
            "non-canonical window ID"
        );
    }
    Ok(parts)
}

#[derive(Debug, PartialEq)]
pub enum Input {
    Key(u32, bool),
    Motion(f64, f64),
    Button(u32, bool),
    Scroll(f64, f64),
}

impl Input {
    pub fn parse(data: &str) -> Result<Self> {
        let words: Vec<_> = data.split_whitespace().collect();
        let state = |s| match s {
            "down" => Ok(true),
            "up" => Ok(false),
            _ => bail!("state must be down or up"),
        };
        let number = |s: &str| -> Result<f64> {
            let n: f64 = s.parse()?;
            ensure!(
                n.is_finite() && n.abs() <= 1_000_000.0,
                "coordinate out of range"
            );
            Ok(n)
        };
        match words.as_slice() {
            ["key", code, s] => {
                let code = code.parse()?;
                ensure!(code <= 767, "invalid Linux key code");
                Ok(Self::Key(code, state(s)?))
            }
            ["button", code, s] => {
                let code = code.parse()?;
                ensure!((0x100..=0x2ff).contains(&code), "invalid Linux button code");
                Ok(Self::Button(code, state(s)?))
            }
            ["motion", x, y] => Ok(Self::Motion(number(x)?, number(y)?)),
            ["scroll", x, y] => Ok(Self::Scroll(number(x)?, number(y)?)),
            _ => bail!("expected key CODE down|up, motion X Y, button CODE down|up, or scroll X Y"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_ambiguous_paths() {
        for path in [
            "windows",
            "/../ctl",
            "/windows//1",
            "/windows/1/",
            "/./ctl",
            "/windows/+1",
            "/windows/01/input",
        ] {
            assert!(components(path).is_err());
        }
        assert_eq!(
            components("/windows/1/input").unwrap(),
            ["windows", "1", "input"]
        );
    }
    #[test]
    fn validates_input_before_delivery() {
        assert_eq!(Input::parse("key 30 down\n").unwrap(), Input::Key(30, true));
        for data in [
            "motion NaN 0",
            "motion inf 1",
            "key 9999 down",
            "key 30 repeat",
            "button 1 down",
            "key 30 down\nkey 30 up",
        ] {
            assert!(Input::parse(data).is_err(), "{data}");
        }
    }
}
