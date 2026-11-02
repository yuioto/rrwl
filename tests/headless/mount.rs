use crate::support::{State, start_server, wait_exit};
use std::{
    os::unix::net::UnixStream,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};
use wayland_client::{Connection, protocol::wl_keyboard::KeyState};

struct Mount(tempfile::TempDir);

impl Drop for Mount {
    fn drop(&mut self) {
        // Detach even when an assertion fails, before TempDir removes the directory.
        // The adapter can unmount itself when the server shuts down.
        if !Command::new("mountpoint")
            .arg("-q")
            .arg(self.0.path())
            .status()
            .is_ok_and(|status| status.success())
        {
            return;
        }
        let status = Command::new("fusermount")
            .arg("-uz")
            .arg(self.0.path())
            .status();
        if !status.is_ok_and(|status| status.success()) {
            eprintln!("failed to unmount {}", self.0.path().display());
        }
    }
}

fn command(program: &str, args: &[&str], mount: &Path) -> Vec<u8> {
    let output = Command::new(program)
        .args(args)
        .current_dir(mount)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{program} {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
#[ignore = "requires plan9port 9pfuse, fusermount, and access to /dev/fuse"]
fn mounted_files_deliver_frames_input_and_lifecycle() {
    let adapter = std::env::var_os("RRWL_9PFUSE").expect("set RRWL_9PFUSE to plan9port 9pfuse");
    let runtime = tempfile::tempdir().unwrap();
    let mut server = start_server(runtime.path());
    let mount = Mount(tempfile::tempdir().unwrap());
    let status = Command::new(adapter)
        .args(["-A", "0"])
        .arg(format!(
            "unix!{}",
            runtime.path().join("rrwl/fs.sock").display()
        ))
        .arg(mount.0.path())
        .status()
        .unwrap();
    assert!(status.success(), "9pfuse failed to mount");
    let path = mount.0.path();
    let start = Instant::now();
    while !path.join("output/info").exists() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "mount did not become ready"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let root = command("ls", &["-1"], path);
    assert_eq!(root, b"ctl\noutput\nwindows\n");
    let info: serde_json::Value =
        serde_json::from_slice(&command("cat", &["output/info"], path)).unwrap();
    assert_eq!(info["width"], 128);
    let before = command("cat", &["output/frame.ppm"], path);
    assert!(before.starts_with(b"P6\n128 48\n255\n"));
    assert_eq!(command("ls", &["-1", "windows"], path), b"");

    let stream = UnixStream::connect(runtime.path().join("wayland-rrwl")).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let connection = Connection::from_socket(stream).unwrap();
    let mut queue = connection.new_event_queue();
    let qh = queue.handle();
    connection.display().get_registry(&qh, ());
    let mut state = State::default();
    queue.roundtrip(&mut state).unwrap();
    let surface = state.compositor.as_ref().unwrap().create_surface(&qh, ());
    let xdg = state.wm.as_ref().unwrap().get_xdg_surface(&surface, &qh, 0);
    let top = xdg.get_toplevel(&qh, 0);
    top.set_title("Mounted test window".into());
    state.sizes.push((0, 0));
    state.surfaces.push(surface.clone());
    surface.commit();
    for _ in 0..5 {
        queue.roundtrip(&mut state).unwrap();
    }
    assert_eq!(command("ls", &["-1", "windows"], path), b"1\n");
    let info: serde_json::Value =
        serde_json::from_slice(&command("cat", &["windows/1/info"], path)).unwrap();
    assert_eq!(info["title"], "Mounted test window");
    assert_eq!(info["mapped"], true);
    let frame = command("cat", &["windows/1/frame.ppm"], path);
    let header = b"P6\n128 48\n255\n";
    assert!(frame.starts_with(header));
    assert_eq!(frame.len(), header.len() + 128 * 48 * 3);
    assert!(
        frame[header.len()..]
            .as_chunks::<3>()
            .0
            .iter()
            .all(|pixel| *pixel == [255, 0, 0])
    );
    assert_eq!(command("cat", &["output/frame.ppm"], path), frame);
    assert_ne!(before, frame);

    for event in [
        "key 30 down",
        "key 30 up",
        "motion 20 20",
        "motion 21 20",
        "button 272 down",
        "button 272 up",
        "scroll 0 10",
    ] {
        command(
            "sh",
            &["-c", "echo \"$1\" > windows/1/input", "sh", event],
            path,
        );
    }
    queue.roundtrip(&mut state).unwrap();
    assert_eq!(
        state.keys,
        [(30, KeyState::Pressed), (30, KeyState::Released)]
    );
    assert!(state.motions > 0);
    assert_eq!(state.buttons, 2);
    assert!(state.axes > 0);
    command("sh", &["-c", "echo close > windows/1/ctl"], path);
    queue.roundtrip(&mut state).unwrap();
    assert_eq!(state.closes, 1);
    top.destroy();
    xdg.destroy();
    surface.destroy();
    queue.roundtrip(&mut state).unwrap();
    assert_eq!(command("ls", &["-1", "windows"], path), b"");
    assert_eq!(command("cat", &["output/frame.ppm"], path), before);
    command("sh", &["-c", "echo quit > ctl"], path);
    wait_exit(&mut server);
}
