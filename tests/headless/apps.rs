//! Opt-in checks with real applications on a private 720p display.
use crate::support::{Server, serve, wait_exit};
use anyhow::{Context, Result, ensure};
use rrwl::{transport, vfs::Request};
use std::{
    collections::HashSet,
    env, fs,
    os::unix::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn rrwl(root: &Path) -> Command {
    let binary = env::var_os("RRWL_BIN").unwrap_or_else(|| env!("CARGO_BIN_EXE_rrwl").into());
    let mut cmd = Command::new(std::path::absolute(binary).unwrap());
    cmd.current_dir(root)
        .env("XDG_RUNTIME_DIR", root)
        .env_remove("RRWL_INSTANCE")
        .env_remove("RRWL_SOCKET")
        .env_remove("RRWL_9P_SOCKET")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env_remove("XAUTHORITY");
    cmd
}

fn fullscreen(root: &Path) -> Server {
    serve(rrwl(root), root, "fullscreen", ["1280", "720"])
}

fn call(root: &Path, request: Request) -> Result<Vec<u8>> {
    transport::call(&root.join("rrwl/control.sock"), &request)
}

fn read(root: &Path, path: &str) -> Result<Vec<u8>> {
    call(root, Request::Read { path: path.into() })
}

fn mapped(root: &Path, title: &str) -> Result<bool> {
    let ids = call(
        root,
        Request::List {
            path: "/windows".into(),
        },
    )?;
    if ids != b"1\n" {
        return Ok(false);
    }
    let info: serde_json::Value = serde_json::from_slice(&read(root, "/windows/1/info")?)?;
    Ok(info["mapped"] == true && info["title"].as_str().unwrap_or("").contains(title))
}

struct App(Child);

impl App {
    fn spawn(cmd: &mut Command) -> Result<Self> {
        Ok(Self(
            cmd.process_group(0)
                .spawn()
                .with_context(|| format!("start {cmd:?}"))?,
        ))
    }

    fn until(&mut self, event: &str, check: impl Fn() -> Result<bool>) -> Result<()> {
        let start = Instant::now();
        loop {
            if let Some(status) = self.0.try_wait()? {
                anyhow::bail!("application exited before {event} with {status}");
            }
            if check()? {
                return Ok(());
            }
            ensure!(
                start.elapsed() < Duration::from_secs(10),
                "timeout waiting for {event}"
            );
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn finish(&mut self, name: &str) -> Result<()> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            if let Some(status) = self.0.try_wait()? {
                ensure!(status.success(), "{name} exited with {status}");
                return Ok(());
            }
            thread::sleep(Duration::from_millis(30));
        }
        anyhow::bail!("{name} timed out")
    }
}

impl Drop for App {
    fn drop(&mut self) {
        use rustix::process::{Pid, Signal, kill_process, kill_process_group};
        if let Ok(None) = self.0.try_wait()
            && let Some(pid) = Pid::from_raw(self.0.id() as i32)
        {
            // Let rrwl run close its own client and private X server first.
            let _ = kill_process(pid, Signal::TERM);
            for _ in 0..100 {
                if let Ok(Some(_)) = self.0.try_wait() {
                    return;
                }
                thread::sleep(Duration::from_millis(50));
            }
            let _ = kill_process_group(pid, Signal::KILL);
            let _ = self.0.wait();
        }
    }
}

#[test]
#[ignore = "requires a Wayland-capable Chrome"]
fn chrome() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let _server = fullscreen(root);
    let page = root.join("test.html");
    fs::write(
        &page,
        r#"<!doctype html><title>Ready</title>
<style>html{background:rgb(17,115,83)}</style>
<script>
onclick = () => {
  document.title='Clicked';
  document.documentElement.style.background='rgb(195,58,33)';
};
onkeydown = e => {document.title=e.code};
</script>"#,
    )?;
    let mut chrome = App::spawn(
        rrwl(root)
            .args(["run", "--"])
            .arg(env::var_os("CHROME").unwrap_or_else(|| "google-chrome-stable".into()))
            .args([
                "--ozone-platform=wayland",
                "--disable-gpu",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--disable-sync",
                "--disable-extensions",
                "--password-store=basic",
            ])
            .arg(format!("--user-data-dir={}/chrome", root.display()))
            .arg(format!("--app=file://{}", page.display())),
    )?;
    let matches = |title, color: [u8; 4]| -> Result<bool> {
        if !mapped(root, title)? {
            return Ok(false);
        }
        let pixels = read(root, "/windows/1/frame.rgba")?;
        let offset = (360 * 1280 + 640) * 4;
        Ok(pixels.len() == 1280 * 720 * 4 && pixels[offset..offset + 4] == color)
    };
    let input = |data: &str| {
        call(
            root,
            Request::Write {
                path: "/windows/1/input".into(),
                data: data.into(),
            },
        )
    };
    chrome.until("first frame", || matches("Ready", [17, 115, 83, 255]))?;
    for cmd in ["motion 640 360", "button 272 down", "button 272 up"] {
        input(cmd)?;
    }
    let red = [195, 58, 33, 255];
    chrome.until("click and repaint", || matches("Clicked", red))?;
    input("key 30 down")?;
    input("key 30 up")?;
    chrome.until("keyboard input", || matches("KeyA", red))
}

#[test]
#[ignore = "requires RRWL_RENDER_NODE and vkcube"]
fn vulkan_native() -> Result<()> {
    vulkan(false)
}

#[test]
#[ignore = "requires RRWL_RENDER_NODE, vkcube and Xwayland"]
fn vulkan_xwayland() -> Result<()> {
    vulkan(true)
}

fn vulkan(xwayland: bool) -> Result<()> {
    ensure!(
        env::var_os("RRWL_RENDER_NODE").is_some_and(|node| !node.is_empty()),
        "set RRWL_RENDER_NODE to the client GPU's DRM render node"
    );
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let _server = fullscreen(root);
    let mut cmd = rrwl(root);
    cmd.arg("run");
    if xwayland {
        // Model a short-lived launcher followed by a game on the same display.
        cmd.args([
            "--xwayland",
            "--",
            "sh",
            "-ec",
            r#"ulimit -c 0
vkcube --wsi xcb --c 3 --suppress_popups
exec vkcube --wsi xcb --c 120 --suppress_popups"#,
        ]);
    } else {
        cmd.args([
            "--",
            "vkcube",
            "--wsi",
            "wayland",
            "--c",
            "120",
            "--suppress_popups",
        ]);
    }
    let mut cube = App::spawn(&mut cmd)?;
    let start = Instant::now();
    let mut samples = HashSet::new();
    loop {
        if let Some(status) = cube.0.try_wait()? {
            ensure!(status.success(), "vkcube exited with {status}");
            break;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(14),
            "vkcube timed out"
        );
        let pixels = read(root, "/output/frame.rgba")?;
        ensure!(pixels.len() == 1280 * 720 * 4, "unexpected frame size");
        let red: Vec<_> = pixels.iter().step_by(79 * 4).copied().collect();
        if red.iter().collect::<HashSet<_>>().len() > 3 {
            samples.insert(red);
        }
        thread::sleep(Duration::from_millis(80));
    }
    if xwayland {
        // IDs are never reused. Check the whole lifetime, including client handoff.
        let info: serde_json::Value = serde_json::from_slice(&read(root, "/output/info")?)?;
        ensure!(
            info["next_window_id"] == 2,
            "Xwayland window changed between clients"
        );
    }
    ensure!(
        samples.len() >= 5,
        "only {} distinct samples",
        samples.len()
    );
    println!(
        "Vulkan readback passed with {} distinct samples",
        samples.len()
    );
    Ok(())
}

#[test]
#[ignore = "requires FFmpeg and mpv with the wlshm video output"]
fn video() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut server = fullscreen(root);
    let ffmpeg = || {
        let mut cmd = Command::new("ffmpeg");
        cmd.current_dir(root)
            .args(["-nostdin", "-loglevel", "error"]);
        cmd
    };
    App::spawn(ffmpeg().args([
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=1280x720:rate=60",
        "-t",
        "4",
        "-c:v",
        "mpeg4",
        "-q:v",
        "4",
        "test.mkv",
    ]))?
    .finish("test pattern")?;
    let mut player = App::spawn(
        rrwl(root)
            .args([
                "run",
                "--",
                "mpv",
                "--no-config",
                "--no-audio",
                "--vo=wlshm",
                "--geometry=1280x720",
                "--loop-file=inf",
                "--msg-level=all=warn",
            ])
            .arg(root.join("test.mkv")),
    )?;
    player.until("mpv window", || mapped(root, "test.mkv"))?;

    // Check the raw stdout stream, including a clean exit when its reader closes.
    let mut stream = App::spawn(
        rrwl(root)
            .args(["stream", "/output/frame.rgba", "30"])
            .stdout(Stdio::piped()),
    )?;
    App::spawn(ffmpeg().stdin(stream.0.stdout.take().unwrap()).args([
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgba",
        "-video_size",
        "1280x720",
        "-i",
        "pipe:0",
        "-frames:v",
        "30",
        "-f",
        "framemd5",
        "checksums",
    ]))?
    .finish("video checksum")?;
    stream.finish("rrwl stream")?;
    let file = fs::read_to_string(root.join("checksums"))?;
    let frames: Vec<_> = file
        .lines()
        .filter(|line| line.starts_with("0,"))
        .filter_map(|line| line.split(',').nth(5))
        .collect();
    let distinct = frames.iter().collect::<HashSet<_>>().len();
    println!("{distinct} distinct frames out of {}", frames.len());
    ensure!(
        frames.len() == 30 && distinct > 1,
        "incomplete or static video"
    );

    for (fps, path) in [
        ("30", "/output/frame.rgba"),
        ("60", "/windows/1/frame.rgba"),
    ] {
        App::spawn(rrwl(root).args(["bench", "--fps", fps, "--path", path]))?
            .finish("rrwl bench")?;
    }
    call(
        root,
        Request::Write {
            path: "/windows/1/ctl".into(),
            data: "close".into(),
        },
    )?;
    player.finish("mpv")?;
    call(
        root,
        Request::Write {
            path: "/ctl".into(),
            data: "quit".into(),
        },
    )?;
    wait_exit(&mut server);
    Ok(())
}
