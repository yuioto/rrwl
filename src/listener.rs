//! Private Unix listeners with exclusive ownership and stale-socket recovery.
use anyhow::{Result, bail, ensure};
use std::{
    io::ErrorKind,
    os::unix::{
        fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
};

pub(crate) struct LockedListener {
    listener: UnixListener,
    _lock: std::fs::File,
    path: PathBuf,
}
impl LockedListener {
    pub(crate) fn bind(path: &Path) -> Result<Self> {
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
            path: path.into(),
        })
    }
    pub(crate) fn accept(&self) -> std::io::Result<(UnixStream, std::os::unix::net::SocketAddr)> {
        self.listener.accept()
    }
}
impl Drop for LockedListener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl std::os::fd::AsFd for LockedListener {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.listener.as_fd()
    }
}
