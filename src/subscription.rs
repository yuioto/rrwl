//! Timed reads use the existing event-loop deadline, never an extra worker.
use crate::vfs::{FileSystem, components};
use anyhow::{Result, ensure};
use std::time::{Duration, Instant};

pub(crate) struct Frames {
    pub next: Instant,
    start: Instant,
    interval: Duration,
    seq: u64,
    path: String,
}

impl Frames {
    pub fn new(path: String, fps: u32) -> Result<Self> {
        ensure!((1..=60).contains(&fps), "fps must be between 1 and 60");
        ensure!(
            matches!(
                components(&path)?.as_slice(),
                ["output", "frame.rgba"] | ["windows", _, "frame.rgba"]
            ),
            "expected a frame.rgba path"
        );
        let start = Instant::now();
        Ok(Self {
            next: start,
            start,
            interval: Duration::from_secs_f64(1.0 / fps as f64),
            seq: 0,
            path,
        })
    }

    pub fn frame(&mut self, fs: &mut impl FileSystem, header: &mut Vec<u8>) -> Result<Vec<u8>> {
        let now = Instant::now();
        self.next = now + self.interval;
        let (w, h) = fs.frame_size(&self.path)?;
        let data = fs.read(&self.path)?;
        header.extend(w.to_be_bytes());
        header.extend(h.to_be_bytes());
        header.extend(self.seq.to_be_bytes());
        header.extend((now.duration_since(self.start).as_micros() as u64).to_be_bytes());
        self.seq += 1;
        Ok(data)
    }
}

pub(crate) enum Subscription {
    Capture(Frames),
    Windows(Option<u64>),
    Guard(u64),
}

impl Subscription {
    pub fn deadline(&self, fs: &impl FileSystem) -> Option<Instant> {
        match self {
            Self::Capture(frames) => Some(frames.next),
            Self::Windows(last) => (*last != Some(fs.window_revision())).then(Instant::now),
            Self::Guard(_) => None,
        }
    }
    pub fn sample(&mut self, fs: &mut impl FileSystem, header: &mut Vec<u8>) -> Result<Vec<u8>> {
        match self {
            Self::Capture(frames) => frames.frame(fs, header),
            Self::Guard(window) => {
                fs.stat(&format!("/windows/{window}/input"))?;
                Ok(Vec::new())
            }
            Self::Windows(last) => {
                let revision = fs.window_revision();
                let mut windows = Vec::new();
                for id in fs.list("/windows")? {
                    let info = fs.read(&format!("/windows/{id}/info"))?;
                    windows.push(serde_json::from_slice::<serde_json::Value>(&info)?);
                }
                *last = Some(revision);
                Ok(serde_json::to_vec(
                    &serde_json::json!({"revision":revision,"windows":windows}),
                )?)
            }
        }
    }
}
