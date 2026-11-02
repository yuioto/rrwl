use std::{
    io::{Read, Write},
    os::{fd::AsFd, unix::net::UnixStream},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use wayland_client::{
    Connection, Dispatch, QueueHandle, delegate_noop,
    protocol::{
        wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_pointer, wl_registry, wl_seat,
        wl_shm, wl_shm_pool, wl_surface,
    },
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

#[derive(Default)]
struct State {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm: Option<xdg_wm_base::XdgWmBase>,
    surfaces: Vec<wl_surface::WlSurface>,
    sizes: Vec<(i32, i32)>,
    keys: Vec<(u32, wl_keyboard::KeyState)>,
    motions: usize,
    buttons: usize,
    axes: usize,
    frames: usize,
    entered_keys: Vec<Vec<u8>>,
    depressed_modifiers: u32,
    button_releases: usize,
    pointer_leaves: usize,
    paused: std::collections::HashSet<usize>,
}
impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        s: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => s.compositor = Some(registry.bind(name, version.min(4), qh, ())),
                "wl_shm" => s.shm = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => s.wm = Some(registry.bind(name, version.min(6), qh, ())),
                "wl_seat" => {
                    let seat: wl_seat::WlSeat = registry.bind(name, version.min(7), qh, ());
                    seat.get_keyboard(qh, ());
                    seat.get_pointer(qh, ());
                }
                _ => (),
            }
        }
    }
}
impl Dispatch<xdg_wm_base::XdgWmBase, ()> for State {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel, usize> for State {
    fn event(
        s: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        i: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = event {
            s.sizes[*i] = (width, height);
        }
    }
}
impl Dispatch<xdg_surface::XdgSurface, usize> for State {
    fn event(
        s: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        i: &usize,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            if s.paused.contains(i) {
                return;
            }
            let (w, h) = s.sizes[*i];
            assert!(w > 0 && h > 0);
            let color: u32 = if *i == 0 { 0xffff0000 } else { 0xff00ff00 };
            let mut file = tempfile::tempfile().unwrap();
            // A border outside xdg window geometry must not leak into the tile.
            let (bw, bh) = (w + 4, h + 4);
            let mut pixels = Vec::new();
            for y in 0..bh {
                for x in 0..bw {
                    let pixel: u32 = if x >= 2 && x < w + 2 && y >= 2 && y < h + 2 {
                        color
                    } else {
                        0xff0000ff
                    };
                    pixels.extend_from_slice(&pixel.to_ne_bytes());
                }
            }
            file.write_all(&pixels).unwrap();
            xdg.set_window_geometry(2, 2, w, h);
            let pool = s
                .shm
                .as_ref()
                .unwrap()
                .create_pool(file.as_fd(), bw * bh * 4, qh, ());
            let buffer = pool.create_buffer(0, bw, bh, bw * 4, wl_shm::Format::Argb8888, qh, ());
            s.surfaces[*i].attach(Some(&buffer), 0, 0);
            s.surfaces[*i].damage_buffer(0, 0, bw, bh);
            s.surfaces[*i].commit();
            pool.destroy();
        }
    }
}
impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(
        s: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Key {
                key,
                state: wayland_client::WEnum::Value(state),
                ..
            } => s.keys.push((key, state)),
            wl_keyboard::Event::Enter { keys, .. } => s.entered_keys.push(keys),
            wl_keyboard::Event::Modifiers { mods_depressed, .. } => {
                s.depressed_modifiers = mods_depressed
            }
            _ => (),
        }
    }
}
impl Dispatch<wl_pointer::WlPointer, ()> for State {
    fn event(
        s: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Motion { .. } => s.motions += 1,
            wl_pointer::Event::Button { state, .. } => {
                s.buttons += 1;
                if state == wayland_client::WEnum::Value(wl_pointer::ButtonState::Released) {
                    s.button_releases += 1;
                }
            }
            wl_pointer::Event::Leave { .. } => s.pointer_leaves += 1,
            wl_pointer::Event::Axis { .. } => s.axes += 1,
            _ => (),
        }
    }
}
impl Dispatch<wl_callback::WlCallback, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.frames += 1;
        }
    }
}
impl Dispatch<wl_buffer::WlBuffer, ()> for State {
    fn event(
        _: &mut Self,
        b: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            b.destroy();
        }
    }
}
delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_seat::WlSeat);

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn request(runtime: &std::path::Path, value: serde_json::Value) -> (u8, Vec<u8>) {
    let mut stream = UnixStream::connect(runtime.join("rrwl/control.sock")).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    writeln!(stream, "{value}").unwrap();
    let mut head = [0; 5];
    stream.read_exact(&mut head).unwrap();
    let mut data = vec![0; u32::from_be_bytes(head[1..].try_into().unwrap()) as usize];
    stream.read_exact(&mut data).unwrap();
    (head[0], data)
}
#[test]
fn real_clients_render_tile_and_receive_filesystem_input() {
    let runtime = tempfile::tempdir().unwrap();
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_rrwl"))
            .args(["serve", "128", "48"])
            .env("XDG_RUNTIME_DIR", runtime.path())
            .env_remove("RRWL_SOCKET")
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let start = Instant::now();
    let stream = loop {
        if let Ok(stream) = UnixStream::connect(runtime.path().join("wayland-rrwl")) {
            break stream;
        }
        assert!(server.0.try_wait().unwrap().is_none(), "server exited");
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(10));
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let conn = Connection::from_socket(stream).unwrap();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    let mut state = State::default();
    queue.roundtrip(&mut state).unwrap();
    let mut windows = vec![];
    for i in 0..2 {
        let surface = state.compositor.as_ref().unwrap().create_surface(&qh, ());
        let xdg = state.wm.as_ref().unwrap().get_xdg_surface(&surface, &qh, i);
        let top = xdg.get_toplevel(&qh, i);
        top.set_title(format!("test-{i}"));
        state.sizes.push((0, 0));
        state.surfaces.push(surface.clone());
        surface.commit();
        windows.push((top, xdg));
    }
    for _ in 0..4 {
        queue.roundtrip(&mut state).unwrap();
    }
    assert_eq!(state.sizes, [(64, 48), (64, 48)]);
    for surface in &state.surfaces {
        surface.frame(&qh, ());
        surface.commit();
    }
    for _ in 0..3 {
        queue.roundtrip(&mut state).unwrap();
    }
    assert_eq!(
        state.frames, 2,
        "each committed frame request must complete"
    );
    queue.roundtrip(&mut state).unwrap();
    assert_eq!(state.frames, 2, "frame callbacks must only complete once");
    let req = |v| request(runtime.path(), v);
    assert_eq!(
        req(serde_json::json!({"op":"list", "path":"/windows"})),
        (0, b"1\n2\n".to_vec())
    );
    let (status, ppm) = req(serde_json::json!({"op":"read", "path":"/output/frame.ppm"}));
    assert_eq!(status, 0, "{}", String::from_utf8_lossy(&ppm));
    let header = b"P6\n128 48\n255\n";
    assert!(ppm.starts_with(header));
    assert_eq!(&ppm[header.len()..header.len() + 3], &[255, 0, 0]);
    assert_eq!(
        &ppm[header.len() + 64 * 3..header.len() + 65 * 3],
        &[0, 255, 0]
    );
    for data in [
        "key 30 down",
        "key 30 up",
        "motion 10 10",
        "motion 20 20",
        "button 272 down",
        "button 272 up",
        "scroll 0 10",
    ] {
        let (status, error) =
            req(serde_json::json!({"op":"write", "path":"/windows/1/input", "data":data}));
        assert_eq!(status, 0, "{}", String::from_utf8_lossy(&error));
    }
    queue.roundtrip(&mut state).unwrap();
    assert_eq!(
        state.keys,
        [
            (30, wl_keyboard::KeyState::Pressed),
            (30, wl_keyboard::KeyState::Released)
        ]
    );
    assert!(state.motions >= 1);
    assert_eq!(state.buttons, 2);
    assert!(state.axes >= 1);
    assert_eq!(
        req(serde_json::json!({"op":"write","path":"/windows/1/input","data":"motion NaN 0"})).0,
        1
    );
    assert_eq!(req(serde_json::json!({"op":"read","path":"/../ctl"})).0, 1);
    let write_input = |id, data| {
        req(serde_json::json!({"op":"write","path":format!("/windows/{id}/input"),"data":data})).0
    };
    assert_eq!(write_input(1, "key 42 down"), 0);
    assert_eq!(write_input(1, "key 42 down"), 1);
    queue.roundtrip(&mut state).unwrap();
    assert_ne!(state.depressed_modifiers, 0);
    assert_eq!(
        req(serde_json::json!({"op":"write","path":"/windows/2/ctl","data":"focus"})).0,
        0
    );
    queue.roundtrip(&mut state).unwrap();
    assert_eq!(
        state.keys.last(),
        Some(&(42, wl_keyboard::KeyState::Released))
    );
    assert!(state.entered_keys.last().unwrap().is_empty());
    assert_eq!(state.depressed_modifiers, 0);
    assert_eq!(write_input(2, "key 42 up"), 1);

    assert_eq!(write_input(1, "motion 10 10"), 0);
    assert_eq!(write_input(1, "button 272 down"), 0);
    assert_eq!(write_input(1, "button 272 down"), 1);
    assert_eq!(write_input(2, "motion 10 10"), 1);
    assert_eq!(write_input(2, "button 272 up"), 1);
    assert_eq!(write_input(1, "key 42 down"), 0);
    let releases_before = state.button_releases;
    let leaves_before = state.pointer_leaves;
    state.paused.insert(0);
    state.surfaces[0].attach(None, 0, 0);
    state.surfaces[0].commit();
    for _ in 0..4 {
        queue.roundtrip(&mut state).unwrap();
    }
    assert_eq!(state.sizes[1], (128, 48));
    assert_eq!(state.button_releases, releases_before + 1);
    assert!(state.pointer_leaves > leaves_before);
    assert_eq!(
        state.keys.last(),
        Some(&(42, wl_keyboard::KeyState::Released))
    );
    assert!(state.entered_keys.last().unwrap().is_empty());
    assert_eq!(state.depressed_modifiers, 0);
    assert_eq!(write_input(1, "key 30 down"), 1);
    assert_eq!(write_input(2, "button 272 down"), 1);
    assert_eq!(write_input(2, "motion 10 10"), 0);
    assert_eq!(write_input(2, "button 272 down"), 0);
    assert_eq!(write_input(2, "button 272 up"), 0);
    assert_eq!(write_input(2, "key 30 down"), 0);
    assert_eq!(write_input(2, "key 30 up"), 0);
    state.paused.remove(&0);
    state.surfaces[0].commit();
    for _ in 0..5 {
        queue.roundtrip(&mut state).unwrap();
    }
    assert_eq!(state.sizes, [(64, 48), (64, 48)]);

    assert_eq!(write_input(2, "motion 10 10"), 0);
    assert_eq!(write_input(2, "button 272 down"), 0);
    assert_eq!(write_input(2, "key 42 down"), 0);
    windows[1].0.destroy();
    windows[1].1.destroy();
    state.surfaces[1].destroy();
    for _ in 0..3 {
        queue.roundtrip(&mut state).unwrap();
    }
    assert_eq!(state.sizes[0], (128, 48));
    assert!(state.entered_keys.last().unwrap().is_empty());
    assert_eq!(state.depressed_modifiers, 0);
    assert_eq!(write_input(1, "button 272 down"), 1);
    assert_eq!(write_input(1, "motion 10 10"), 0);
    assert_eq!(write_input(1, "button 272 down"), 0);
    assert_eq!(write_input(1, "button 272 up"), 0);
    assert_eq!(write_input(1, "key 30 down"), 0);
    assert_eq!(write_input(1, "key 30 up"), 0);
    assert_eq!(
        req(serde_json::json!({"op":"read","path":"/windows/2/info"})).0,
        1
    );
    assert_eq!(
        req(serde_json::json!({"op":"write","path":"/ctl","data":"quit"})).0,
        0
    );
    assert!(server.0.wait().unwrap().success());
    assert!(!runtime.path().join("rrwl/control.sock").exists());
}

fn start_server(runtime: &std::path::Path) -> Server {
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_rrwl"))
            .args(["serve", "128", "48"])
            .env("XDG_RUNTIME_DIR", runtime)
            .env_remove("RRWL_SOCKET")
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let start = Instant::now();
    loop {
        assert!(
            server.0.try_wait().unwrap().is_none(),
            "server exited during startup"
        );
        if UnixStream::connect(runtime.join("wayland-rrwl")).is_ok()
            && let Ok(mut stream) = UnixStream::connect(runtime.join("rrwl/control.sock"))
        {
            stream
                .set_read_timeout(Some(Duration::from_millis(200)))
                .unwrap();
            if writeln!(stream, "{{\"op\":\"list\",\"path\":\"/\"}}").is_ok() {
                let mut status = [255];
                if stream.read_exact(&mut status).is_ok() && status[0] == 0 {
                    break;
                }
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "server did not become ready"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    server
}

fn wait_exit(server: &mut Server) {
    let start = Instant::now();
    loop {
        if let Some(status) = server.0.try_wait().unwrap() {
            assert!(status.success());
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "shutdown timed out"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn signals_and_crashes_allow_restart_without_replacing_live_instance() {
    use rustix::process::{Pid, Signal, kill_process};
    let runtime = tempfile::tempdir().unwrap();
    for signal in [Signal::INT, Signal::TERM] {
        let mut server = start_server(runtime.path());
        let second = Command::new(env!("CARGO_BIN_EXE_rrwl"))
            .args(["serve"])
            .env("XDG_RUNTIME_DIR", runtime.path())
            .env_remove("RRWL_SOCKET")
            .output()
            .unwrap();
        assert!(!second.status.success());
        assert_eq!(
            request(runtime.path(), serde_json::json!({"op":"list","path":"/"})).0,
            0
        );
        kill_process(Pid::from_raw(server.0.id() as i32).unwrap(), signal).unwrap();
        wait_exit(&mut server);
        assert!(!runtime.path().join("rrwl/control.sock").exists());
        assert!(!runtime.path().join("wayland-rrwl").exists());
    }
    let mut server = start_server(runtime.path());
    server.0.kill().unwrap();
    server.0.wait().unwrap();
    assert!(runtime.path().join("rrwl/control.sock").exists());
    let mut restarted = start_server(runtime.path());
    assert_eq!(
        request(
            runtime.path(),
            serde_json::json!({"op":"write","path":"/ctl","data":"quit"})
        )
        .0,
        0
    );
    wait_exit(&mut restarted);
}

#[test]
fn startup_preserves_existing_files_and_legacy_listeners() {
    use std::os::unix::{
        fs::{PermissionsExt, symlink},
        net::UnixListener,
    };
    let runtime = tempfile::tempdir().unwrap();
    let directory = runtime.path().join("rrwl");
    std::fs::create_dir(&directory).unwrap();
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
    let socket = directory.join("control.sock");
    let attempt = || {
        let status = Command::new(env!("CARGO_BIN_EXE_rrwl"))
            .args(["serve"])
            .env("XDG_RUNTIME_DIR", runtime.path())
            .env_remove("RRWL_SOCKET")
            .output()
            .unwrap();
        assert!(!status.status.success());
    };
    std::fs::write(&socket, b"keep").unwrap();
    attempt();
    assert_eq!(std::fs::read(&socket).unwrap(), b"keep");
    std::fs::remove_file(&socket).unwrap();
    let target = directory.join("target");
    std::fs::write(&target, b"keep").unwrap();
    symlink(&target, &socket).unwrap();
    attempt();
    assert!(socket.is_symlink());
    std::fs::remove_file(&socket).unwrap();
    let listener = UnixListener::bind(&socket).unwrap();
    attempt();
    assert!(UnixStream::connect(&socket).is_ok());
    drop(listener);
    let mut server = start_server(runtime.path());
    assert_eq!(
        request(
            runtime.path(),
            serde_json::json!({"op":"write","path":"/ctl","data":"quit"})
        )
        .0,
        0
    );
    wait_exit(&mut server);
}

#[test]
fn unmapped_windows_release_tiles_and_can_remap() {
    let runtime = tempfile::tempdir().unwrap();
    let mut server = start_server(runtime.path());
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
    let req = |value| request(runtime.path(), value);
    let info = |id| {
        let (status, bytes) =
            req(serde_json::json!({"op":"read","path":format!("/windows/{id}/info")}));
        assert_eq!(status, 0);
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };
    let mut windows = vec![];
    state.paused.insert(1);
    for i in 0..2 {
        let surface = state.compositor.as_ref().unwrap().create_surface(&qh, ());
        let xdg = state.wm.as_ref().unwrap().get_xdg_surface(&surface, &qh, i);
        let top = xdg.get_toplevel(&qh, i);
        state.sizes.push((0, 0));
        state.surfaces.push(surface.clone());
        surface.commit();
        windows.push((top, xdg));
    }
    for _ in 0..5 {
        queue.roundtrip(&mut state).unwrap();
    }
    assert_eq!(info(1)["width"], 128);
    assert_eq!(info(2)["mapped"], false);
    for (file, data) in [("input", "key 30 down"), ("ctl", "focus")] {
        assert_eq!(
            req(serde_json::json!({"op":"write","path":format!("/windows/2/{file}"),"data":data}))
                .0,
            1
        );
    }
    assert_eq!(
        req(serde_json::json!({"op":"read","path":"/windows/2/frame.ppm"})).0,
        1
    );
    // Destroying a never-mapped toplevel must not change the mapped window's focus.
    windows[1].0.destroy();
    windows[1].1.destroy();
    state.surfaces[1].destroy();
    queue.roundtrip(&mut state).unwrap();
    assert_eq!(info(1)["focused"], true);

    // Unmap the last visible window, then complete a fresh handshake on the same ID.
    state.paused.insert(0);
    state.surfaces[0].attach(None, 0, 0);
    state.surfaces[0].commit();
    for _ in 0..3 {
        queue.roundtrip(&mut state).unwrap();
    }
    assert_eq!(info(1)["mapped"], false);
    assert_eq!(info(1)["width"], 0);
    assert_eq!(info(1)["focused"], false);
    state.paused.remove(&0);
    state.surfaces[0].commit();
    for _ in 0..5 {
        queue.roundtrip(&mut state).unwrap();
    }
    assert_eq!(info(1)["mapped"], true);
    assert_eq!(info(1)["focused"], true);
    assert_eq!(info(1)["width"], 128);
    assert_eq!(
        req(serde_json::json!({"op":"read","path":"/windows/1/frame.ppm"})).0,
        0
    );
    drop(queue);
    drop(connection);
    // Disconnect removes all toplevels, even without explicit destroy requests.
    let start = Instant::now();
    loop {
        if req(serde_json::json!({"op":"list","path":"/windows"})).1 == b"\n" {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(3));
    }
    assert_eq!(
        req(serde_json::json!({"op":"write","path":"/ctl","data":"quit"})).0,
        0
    );
    wait_exit(&mut server);
}
