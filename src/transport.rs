//! Bounded, nonblocking Unix transport for the virtual filesystem.
use crate::vfs::{FileSystem, Request};
use anyhow::{Result, bail, ensure};
use std::{
    io::{ErrorKind, Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    time::{Duration, Instant},
};

const MAX_REQUEST: usize = 65536;
struct Peer {
    watch: crate::readiness::Watch,
    stream: UnixStream,
    input: Vec<u8>,
    output: Option<Vec<u8>>,
    sent: usize,
    since: Instant,
}
pub struct Server {
    listener: crate::listener::LockedListener,
    peers: Vec<Peer>,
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
        })
    }
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.peers
            .iter()
            .map(|p| p.since + Duration::from_secs(5))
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
                        sent: 0,
                        since: Instant::now(),
                    });
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => return Err(e.into()),
            }
        }
        self.peers.retain_mut(|peer| {
            if peer.since.elapsed() > Duration::from_secs(5) {
                return false;
            }
            if peer.output.is_none() {
                let mut bytes = [0; 4096];
                match peer.stream.read(&mut bytes) {
                    Ok(0) => return false,
                    Ok(n) => peer.input.extend_from_slice(&bytes[..n]),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => return true,
                    Err(_) => return false,
                }
                if peer.input.len() > MAX_REQUEST {
                    return false;
                }
                if let Some(end) = peer.input.iter().position(|b| *b == b'\n') {
                    let result = serde_json::from_slice::<Request>(&peer.input[..end])
                        .map_err(Into::into)
                        .and_then(|r| fs.execute(r));
                    let (status, payload) = match result {
                        Ok(data) => (0, data),
                        Err(e) => (1, e.to_string().into_bytes()),
                    };
                    let mut output = Vec::with_capacity(5 + payload.len());
                    output.push(status);
                    output.extend_from_slice(&(payload.len() as u32).to_be_bytes());
                    output.extend(payload);
                    peer.output = Some(output);
                }
            }
            if let Some(output) = &peer.output {
                match peer.stream.write(&output[peer.sent..]) {
                    Ok(0) => return false,
                    Ok(n) => peer.sent += n,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => return true,
                    Err(_) => return false,
                }
                return peer.sent < output.len();
            }
            true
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
pub fn call(socket: &Path, request: &Request) -> Result<Vec<u8>> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(Duration::from_secs(6)))?;
    stream.set_write_timeout(Some(Duration::from_secs(6)))?;
    let mut bytes = serde_json::to_vec(request)?;
    bytes.push(b'\n');
    ensure!(bytes.len() <= MAX_REQUEST, "request exceeds 64 KiB");
    stream.write_all(&bytes)?;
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
