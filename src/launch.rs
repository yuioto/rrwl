//! Bind local applications to an existing rrwl display. An Xwayland session
//! survives gaps between clients while the caller holds the display handle.
//!
//! ```no_run
//! use rrwl::launch::{ClientDisplay, Mode};
//! use std::{path::Path, process::Command};
//!
//! let socket = std::env::var("RRWL_SOCKET")?;
//! let mut display = ClientDisplay::connect(Path::new(&socket), Mode::Xwayland)?;
//! for program in ["/opt/games/launcher", "/opt/games/game"] {
//!     display.check()?;
//!     let status = display.configure(&mut Command::new(program)).status()?;
//!     if !status.success() { break; }
//! }
//! # Ok::<(), anyhow::Error>(())
//! ```
use crate::{transport, vfs::Request};
use anyhow::{Context, Result, ensure};
use rustix::event::{PollFd, PollFlags, poll};
use serde::Deserialize;
use std::{
    io::{Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;

#[derive(Deserialize)]
struct Output {
    wayland_display: String,
    width: u32,
    height: u32,
    renderer: String,
}

/// The protocol used by applications launched on this display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Connect a native client to the compositor's Wayland socket.
    Wayland,
    /// Run a private rootful X server shared by this handle's X11 clients.
    Xwayland,
}

/// An application display. Keep it alive until the last client exits.
/// Dropping it shuts down only the X server it created, never rrwl itself.
pub struct ClientDisplay {
    name: String,
    x: Option<XServer>,
}

impl ClientDisplay {
    /// Use the node-local control socket and the same XDG_RUNTIME_DIR as rrwl.
    pub fn connect(socket: &Path, mode: Mode) -> Result<Self> {
        let reply = transport::call(
            socket,
            &Request::Read {
                path: "/output/info".into(),
            },
        )?;
        let info: Output = serde_json::from_slice(&reply)?;
        ensure!(
            info.wayland_display.starts_with("wayland-rrwl")
                && info
                    .wayland_display
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
            "invalid rrwl display"
        );
        ensure!(
            (1..=4096).contains(&info.width) && (1..=4096).contains(&info.height),
            "invalid rrwl output geometry"
        );
        let x = if mode == Mode::Xwayland {
            Some(XServer::start(&info)?)
        } else {
            None
        };
        Ok(Self {
            name: info.wayland_display,
            x,
        })
    }

    /// Set only this child's display environment, never the launcher's.
    pub fn configure<'a>(&self, command: &'a mut Command) -> &'a mut Command {
        command
            .env_remove("WAYLAND_SOCKET")
            .env_remove("DISPLAY")
            .env_remove("XAUTHORITY")
            .env_remove("WAYLAND_DISPLAY");
        if let Some(x) = &self.x {
            command
                .env("DISPLAY", format!(":{}", x.number))
                .env("XAUTHORITY", x.authority.path())
                .env("XDG_SESSION_TYPE", "x11")
                .env("GDK_BACKEND", "x11")
                .env("QT_QPA_PLATFORM", "xcb")
                .env("SDL_VIDEODRIVER", "x11");
        } else {
            command
                .env("WAYLAND_DISPLAY", &self.name)
                .env("XDG_SESSION_TYPE", "wayland");
        }
        command
    }

    /// Report an unexpected Xwayland exit to a supervising launcher.
    pub fn check(&mut self) -> Result<()> {
        if let Some(x) = &mut self.x {
            ensure!(x.server.try_wait()?.is_none(), "Xwayland disconnected");
        }
        Ok(())
    }
}

struct XServer {
    server: Child,
    authority: NamedTempFile,
    number: u32,
}

fn authority() -> Result<NamedTempFile> {
    let mut file = NamedTempFile::new()?;
    let mut cookie = [0u8; 16];
    getrandom::fill(&mut cookie)
        .map_err(|_| anyhow::anyhow!("cannot generate Xauthority cookie"))?;
    let system = rustix::system::uname();
    // FamilyLocal and an empty number let -displayfd choose a free display.
    file.write_all(&256u16.to_be_bytes())?;
    for field in [
        system.nodename().to_bytes(),
        b"",
        b"MIT-MAGIC-COOKIE-1",
        &cookie,
    ] {
        file.write_all(&u16::try_from(field.len())?.to_be_bytes())?;
        file.write_all(field)?;
    }
    file.flush()?;
    Ok(file)
}

fn display_number(mut pipe: std::process::ChildStdout) -> Result<u32> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut digits = String::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let mut fds = [PollFd::new(&pipe, PollFlags::IN)];
        ensure!(
            !left.is_zero() && poll(&mut fds, Some(&left.try_into()?))? != 0,
            "Xwayland startup timed out"
        );
        let mut byte = [0];
        pipe.read_exact(&mut byte)
            .context("Xwayland failed to start")?;
        if byte[0] == b'\n' {
            break;
        }
        ensure!(
            byte[0].is_ascii_digit() && digits.len() < 6,
            "invalid display number"
        );
        digits.push(byte[0] as char);
    }
    Ok(digits.parse()?)
}

impl XServer {
    fn start(info: &Output) -> Result<Self> {
        let authority = authority()?;
        let mut command = Command::new("Xwayland");
        command
            .env("WAYLAND_DISPLAY", &info.wayland_display)
            .env_remove("WAYLAND_SOCKET")
            .env_remove("DISPLAY")
            .env("XAUTHORITY", authority.path())
            .args([
                "-noreset",
                "-geometry",
                &format!("{}x{}", info.width, info.height),
                "-nolisten",
                "tcp",
                "-auth",
            ])
            .arg(authority.path())
            .args(["-displayfd", "1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped());
        if info.renderer != "gles" {
            command.arg("-shm");
        }
        let mut session = Self {
            server: command.spawn().context("start Xwayland")?,
            authority,
            number: 0,
        };
        let pipe = session
            .server
            .stdout
            .take()
            .context("missing display descriptor")?;
        session.number = display_number(pipe)?;
        ensure!(
            session.server.try_wait()?.is_none(),
            "Xwayland stopped during startup"
        );
        Ok(session)
    }
}

impl Drop for XServer {
    fn drop(&mut self) {
        terminate(&mut self.server);
    }
}

fn terminate(child: &mut Child) {
    use rustix::process::{Pid, Signal, kill_process};
    if let Ok(None) = child.try_wait() {
        if let Some(pid) = Pid::from_raw(child.id() as i32) {
            let _ = kill_process(pid, Signal::TERM);
            for _ in 0..50 {
                if let Ok(Some(_)) = child.try_wait() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Run a foreground command. The caller owns cancellation and signal policy.
pub fn run(
    socket: &Path,
    mode: Mode,
    command: &mut Command,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<i32> {
    use std::os::unix::process::ExitStatusExt;
    let mut display = ClientDisplay::connect(socket, mode)?;
    if stop.load(std::sync::atomic::Ordering::Acquire) {
        return Ok(130);
    }
    let mut app = display
        .configure(command)
        .spawn()
        .context("launch client")?;
    loop {
        match app.try_wait() {
            Ok(Some(status)) => {
                return Ok(status
                    .code()
                    .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)));
            }
            Err(e) => {
                terminate(&mut app);
                return Err(e.into());
            }
            Ok(None) => {}
        }
        if stop.load(std::sync::atomic::Ordering::Acquire) {
            terminate(&mut app);
            return Ok(130);
        }
        if let Err(e) = display.check() {
            terminate(&mut app);
            return Err(e);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cookie_is_local_unique_and_private() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let a = authority()?;
        let b = authority()?;
        assert_eq!(a.as_file().metadata()?.permissions().mode() & 0o077, 0);
        let bytes = std::fs::read(a.path())?;
        assert_eq!(&bytes[..2], &256u16.to_be_bytes());
        assert!(bytes.windows(18).any(|v| v == b"MIT-MAGIC-COOKIE-1"));
        assert_ne!(bytes, std::fs::read(b.path())?);
        Ok(())
    }
}
