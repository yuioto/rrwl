//! Bounded, nonblocking Unix transport for the virtual filesystem.
use crate::subscription::{Frames, Subscription};
use crate::vfs::{FileSystem, Request};
use anyhow::{Result, bail, ensure};
use std::{
    io::{ErrorKind, Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    time::{Duration, Instant},
};

mod bench;
pub use bench::benchmark;

const MAX_REQUEST: usize = 65536;
struct Peer {
    watch: crate::readiness::Watch,
    stream: UnixStream,
    input: Vec<u8>,
    output: Option<Vec<u8>>,
    header: Vec<u8>,
    sent: usize,
    since: Instant,
    subscription: Option<Subscription>,
}
pub struct Server {
    listener: crate::listener::LockedListener,
    peers: Vec<Peer>,
    guarded: Vec<u64>,
    watch: Option<crate::readiness::Watch>,
    handle: smithay::reexports::calloop::LoopHandle<'static, bool>,
}
impl Server {
    pub fn bind(
        path: &Path,
        handle: smithay::reexports::calloop::LoopHandle<'static, bool>,
    ) -> Result<Self> {
        Ok(Self {
            watch: None,
            handle,
            listener: crate::listener::LockedListener::bind(path)?,
            peers: vec![],
            guarded: vec![],
        })
    }
    pub(crate) fn deadline(&self, fs: &impl FileSystem) -> Option<Instant> {
        self.peers
            .iter()
            .filter_map(|p| match (&p.subscription, &p.output) {
                (Some(sub), None) => sub.deadline(fs),
                _ => Some(p.since + Duration::from_secs(5)),
            })
            .min()
    }
    pub fn poll(&mut self, fs: &mut impl FileSystem) -> Result<()> {
        while self.peers.len() < 16 {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(true)?;
                    let watch = crate::readiness::Watch::new(&stream, &self.handle)?;
                    self.peers.push(Peer {
                        watch,
                        stream,
                        input: vec![],
                        output: None,
                        header: Vec::with_capacity(29),
                        sent: 0,
                        since: Instant::now(),
                        subscription: None,
                    });
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => return Err(e.into()),
            }
        }
        let mut subscriptions = self
            .peers
            .iter()
            .filter(|p| p.subscription.is_some())
            .count();
        self.peers.retain_mut(|peer| {
            let keep = peer.poll(fs, &mut subscriptions, &mut self.guarded);
            if !keep && let Some(Subscription::Guard(id)) = peer.subscription {
                // The owner can disappear without a final key-up (e.g. SIGKILL).
                // A destroyed window has already dropped its input.
                let _ = fs.write(&format!("/windows/{id}/ctl"), "release");
                self.guarded.retain(|window| *window != id);
            }
            keep
        });
        if self.peers.len() < 16 {
            if self.watch.is_none() {
                self.watch = Some(crate::readiness::Watch::new(&self.listener, &self.handle)?);
            }
        } else {
            self.watch = None;
        }
        for peer in &mut self.peers {
            peer.watch.writable(peer.output.is_some())?;
        }
        Ok(())
    }
}
impl Peer {
    fn poll(
        &mut self,
        fs: &mut impl FileSystem,
        subscriptions: &mut usize,
        guarded: &mut Vec<u64>,
    ) -> bool {
        if (self.output.is_some() || self.subscription.is_none())
            && self.since.elapsed() > Duration::from_secs(5)
        {
            return false;
        }
        if self.output.is_none() {
            let mut bytes = [0; 4096];
            match self.stream.read(&mut bytes) {
                Ok(0) => return false,
                Ok(_) if self.subscription.is_some() => return false,
                Ok(n) => self.input.extend_from_slice(&bytes[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(_) => return false,
            }
            self.header.clear();
            self.header.resize(5, 0);
            let result = if let Some(sub) = &mut self.subscription {
                if sub.deadline(fs).is_none_or(|next| Instant::now() < next) {
                    return true;
                }
                sub.sample(fs, &mut self.header)
            } else {
                if self.input.len() > MAX_REQUEST {
                    return false;
                }
                let Some(end) = self.input.iter().position(|b| *b == b'\n') else {
                    return true;
                };
                serde_json::from_slice::<Request>(&self.input[..end])
                    .map_err(Into::into)
                    .and_then(|r| match r {
                        Request::Guard { window } => {
                            ensure!(*subscriptions < 4, "too many subscriptions");
                            ensure!(!guarded.contains(&window), "window already guarded");
                            let mut sub = Subscription::Guard(window);
                            let data = sub.sample(fs, &mut self.header)?;
                            guarded.push(window);
                            *subscriptions += 1;
                            self.subscription = Some(sub);
                            Ok(data)
                        }
                        Request::Watch | Request::Stream { .. } => {
                            ensure!(*subscriptions < 4, "too many streams");
                            let mut sub = if let Request::Stream { path, fps } = r {
                                Subscription::Capture(Frames::new(path, fps)?)
                            } else {
                                Subscription::Windows(None)
                            };
                            let data = sub.sample(fs, &mut self.header)?;
                            *subscriptions += 1;
                            self.subscription = Some(sub);
                            Ok(data)
                        }
                        r => fs.execute(r),
                    })
            };
            let (status, payload) = match result {
                Ok(data) => (0, data),
                Err(e) => {
                    self.header.truncate(5);
                    self.subscription = None;
                    (1, e.to_string().into_bytes())
                }
            };
            let len = (self.header.len() - 5 + payload.len()) as u32;
            self.header[0] = status;
            self.header[1..5].copy_from_slice(&len.to_be_bytes());
            self.output = Some(payload);
            self.sent = 0;
            if self.subscription.is_some() {
                self.since = Instant::now();
            }
        }
        let output = self.output.as_ref().unwrap();
        let head = &self.header[self.sent.min(self.header.len())..];
        let body = &output[self.sent.saturating_sub(self.header.len())..];
        match self
            .stream
            .write_vectored(&[std::io::IoSlice::new(head), std::io::IoSlice::new(body)])
        {
            Ok(0) => return false,
            Ok(n) => self.sent += n,
            Err(e) if e.kind() == ErrorKind::WouldBlock => return true,
            Err(_) => return false,
        }
        if self.sent < self.header.len() + output.len() {
            return true;
        }
        self.output = None;
        self.subscription.is_some()
    }
}

pub fn call(socket: &Path, request: &Request) -> Result<Vec<u8>> {
    receive(&mut connect(socket, request)?)
}

fn connect(socket: &Path, request: &Request) -> Result<UnixStream> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(Duration::from_secs(6)))?;
    stream.set_write_timeout(Some(Duration::from_secs(6)))?;
    let mut bytes = serde_json::to_vec(request)?;
    bytes.push(b'\n');
    ensure!(bytes.len() <= MAX_REQUEST, "request exceeds 64 KiB");
    stream.write_all(&bytes)?;
    Ok(stream)
}

/// Forward raw pixels or newline-delimited snapshots until the consumer exits.
pub fn follow(socket: &Path, request: &Request, mut out: impl Write) -> Result<()> {
    let mut stream = connect(socket, request)?;
    let mut frames = FrameHeader::default();
    if matches!(request, Request::Watch) {
        stream.set_read_timeout(None)?;
    }
    loop {
        let mut data = receive(&mut stream)?;
        let bytes = if matches!(request, Request::Watch) {
            data.push(b'\n');
            &data[..]
        } else {
            frames.check(&data)?;
            &data[24..]
        };
        if let Err(e) = out.write_all(bytes).and_then(|_| out.flush()) {
            if e.kind() == ErrorKind::BrokenPipe {
                return Ok(());
            }
            return Err(e.into());
        }
    }
}

#[derive(Default)]
struct FrameHeader {
    size: Option<(u32, u32)>,
    next: u64,
}

impl FrameHeader {
    fn check(&mut self, data: &[u8]) -> Result<()> {
        ensure!(data.len() >= 24, "short frame");
        let w = u32::from_be_bytes(data[..4].try_into()?);
        let h = u32::from_be_bytes(data[4..8].try_into()?);
        let seq = u64::from_be_bytes(data[8..16].try_into()?);
        ensure!(
            (1..=4096).contains(&w)
                && (1..=4096).contains(&h)
                && data.len() - 24 == (w * h * 4) as usize,
            "invalid frame size"
        );
        ensure!(seq == self.next, "invalid frame sequence");
        ensure!(
            *self.size.get_or_insert((w, h)) == (w, h),
            "frame dimensions changed"
        );
        self.next += 1;
        Ok(())
    }
}

fn receive(stream: &mut UnixStream) -> Result<Vec<u8>> {
    let mut header = [0; 5];
    stream.read_exact(&mut header)?;
    let size = u32::from_be_bytes(header[1..].try_into()?) as usize;
    ensure!(size <= 64 * 1024 * 1024 + 32, "response too large");
    let mut data = vec![0; size];
    stream.read_exact(&mut data)?;
    if header[0] != 0 {
        bail!("{}", String::from_utf8_lossy(&data));
    }
    Ok(data)
}

#[test]
fn reject_missing_pixels_sequence_gaps_and_resize() {
    let mut header = FrameHeader::default();
    let mut data = [0; 32];
    data[3] = 2;
    data[7] = 1;
    assert!(header.check(&data[..23]).is_err());
    assert!(header.check(&data[..31]).is_err());
    header.check(&data).unwrap();
    assert!(header.check(&data).is_err());
    data[15] = 2;
    assert!(header.check(&data).is_err());
    data[15] = 1;
    data.swap(3, 7);
    assert!(header.check(&data).is_err());
}
