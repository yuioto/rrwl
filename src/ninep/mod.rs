//! Minimal 9P2000 adapter over a private, persistent Unix socket.
mod fid;
mod session;
mod wire;

use crate::{listener::LockedListener, vfs::FileSystem};
use anyhow::Result;
use session::Session;
use std::{
    io::{ErrorKind, Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    time::{Duration, Instant},
};

struct Peer {
    stream: UnixStream,
    session: Session,
    input: Vec<u8>,
    output: Vec<u8>,
    sent: usize,
    progress: Instant,
}
pub(crate) struct Server {
    listener: LockedListener,
    peers: Vec<Peer>,
}
impl Server {
    pub fn bind(path: &Path) -> Result<Self> {
        Ok(Self {
            listener: LockedListener::bind(path)?,
            peers: Vec::new(),
        })
    }
    pub fn poll(&mut self, fs: &mut impl FileSystem) -> Result<()> {
        while self.peers.len() < 8 {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(true)?;
                    self.peers.push(Peer {
                        stream,
                        session: Session::default(),
                        input: Vec::new(),
                        output: Vec::new(),
                        sent: 0,
                        progress: Instant::now(),
                    });
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => return Err(e.into()),
            }
        }
        self.peers.retain_mut(|peer| peer.poll(fs).unwrap_or(false));
        Ok(())
    }
}
impl Peer {
    fn poll(&mut self, fs: &mut impl FileSystem) -> Result<bool> {
        if (!self.input.is_empty() || !self.output.is_empty())
            && self.progress.elapsed() > Duration::from_secs(5)
        {
            return Ok(false);
        }
        if self.output.is_empty() {
            // Read exactly one frame, leaving pipelined requests in the kernel buffer.
            for _ in 0..2 {
                let target = if self.input.len() < 4 {
                    4
                } else {
                    let size = u32::from_le_bytes(self.input[..4].try_into()?) as usize;
                    if !(7..=self.session.msize).contains(&size) {
                        return Ok(false);
                    }
                    size
                };
                let mut bytes = vec![0; target - self.input.len()];
                match self.stream.read(&mut bytes) {
                    Ok(0) => return Ok(false),
                    Ok(n) => {
                        self.input.extend_from_slice(&bytes[..n]);
                        self.progress = Instant::now();
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) => return Err(e.into()),
                }
                if self.input.len() >= 7 && self.input.len() == target {
                    self.output = self.session.handle(fs, &self.input);
                    self.input.clear();
                    self.sent = 0;
                    break;
                }
            }
        }
        if !self.output.is_empty() {
            match self.stream.write(&self.output[self.sent..]) {
                Ok(0) => return Ok(false),
                Ok(n) => {
                    self.sent += n;
                    self.progress = Instant::now();
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => (),
                Err(e) => return Err(e.into()),
            }
            if self.sent == self.output.len() {
                self.output.clear();
                self.sent = 0;
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
