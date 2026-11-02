//! Bounded, nonblocking Unix transport for the virtual filesystem.
use crate::vfs::{FileSystem, Request};
use anyhow::{Result, bail, ensure};
use std::{
    io::{ErrorKind, Read, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const MAX_REQUEST: usize = 65536;
struct Peer {
    stream: UnixStream,
    input: Vec<u8>,
    output: Option<Vec<u8>>,
    sent: usize,
    since: Instant,
}
pub struct Server {
    listener: UnixListener,
    _lock: std::fs::File,
    peers: Vec<Peer>,
    path: PathBuf,
}
impl Server {
    pub fn bind(path: &Path) -> Result<Self> {
        // Keep this lock file on disk: unlinking it can split concurrent lockers.
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(lock_path)?;
        lock.try_lock()
            .map_err(|e| anyhow::anyhow!("control socket is already in use: {e}"))?;
        match std::fs::symlink_metadata(path) {
            Ok(meta) => {
                ensure!(
                    meta.file_type().is_socket()
                        && meta.uid() == rustix::process::geteuid().as_raw(),
                    "refusing to replace a non-socket or foreign socket: {}",
                    path.display()
                );
                // Nonblocking connect cannot hang on a full listener backlog.
                let probe = rustix::net::socket_with(
                    rustix::net::AddressFamily::UNIX,
                    rustix::net::SocketType::STREAM,
                    rustix::net::SocketFlags::NONBLOCK | rustix::net::SocketFlags::CLOEXEC,
                    None,
                )?;
                let address = rustix::net::SocketAddrUnix::new(path)?;
                match rustix::net::connect(&probe, &address) {
                    Err(rustix::io::Errno::CONNREFUSED) => {
                        let current = std::fs::symlink_metadata(path)?;
                        ensure!(
                            current.dev() == meta.dev() && current.ino() == meta.ino(),
                            "socket changed during startup"
                        );
                        std::fs::remove_file(path)?;
                    }
                    _ => bail!("control socket is already in use: {}", path.display()),
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            _lock: lock,
            peers: vec![],
            path: path.into(),
        })
    }
    pub fn poll(&mut self, fs: &mut impl FileSystem) -> Result<()> {
        while self.peers.len() < 16 {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(true)?;
                    self.peers.push(Peer {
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
                    let mut output = vec![status];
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
        Ok(())
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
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
    ensure!(size <= 64 * 1024 * 1024, "response too large");
    let mut data = vec![0; size];
    stream.read_exact(&mut data)?;
    if header[0] != 0 {
        bail!("{}", String::from_utf8_lossy(&data));
    }
    Ok(data)
}
