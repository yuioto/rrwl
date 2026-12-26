use crate::support::{State, request, start_server, wait_exit};
use std::{
    os::unix::net::UnixStream,
    process::Command,
    time::{Duration, Instant},
};
use wayland_client::Connection;

#[test]
fn invalid_render_node_fails_without_leaving_a_server() {
    let runtime = tempfile::tempdir().unwrap();
    let rejected = Command::new(env!("CARGO_BIN_EXE_rrwl"))
        .arg("serve")
        .env("XDG_RUNTIME_DIR", runtime.path())
        .env("RRWL_RENDER_NODE", "/dev/null")
        .env_remove("RRWL_INSTANCE")
        .env_remove("RRWL_LAYOUT")
        .env_remove("RRWL_SOCKET")
        .env_remove("RRWL_9P_SOCKET")
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("RRWL_RENDER_NODE"));
    for path in ["wayland-rrwl", "rrwl/control.sock", "rrwl/fs.sock"] {
        assert!(!runtime.path().join(path).exists());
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
            .env_remove("RRWL_INSTANCE")
            .env_remove("RRWL_LAYOUT")
            .env_remove("RRWL_SOCKET")
            .env_remove("RRWL_9P_SOCKET")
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
        assert!(!runtime.path().join("rrwl/fs.sock").exists());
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
            .env_remove("RRWL_INSTANCE")
            .env_remove("RRWL_LAYOUT")
            .env_remove("RRWL_SOCKET")
            .env_remove("RRWL_9P_SOCKET")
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
    // A concurrent fork can keep the listener open until exec. Only a
    // refused connection makes this a stale socket that rrwl may replace.
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match UnixStream::connect(&socket) {
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => break,
            Err(e) => panic!("legacy socket probe failed: {e}"),
            Ok(_) => {
                assert!(Instant::now() < deadline, "legacy listener still active");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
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
fn fullscreen_keeps_first_window_at_output_size() {
    exercise_mapping(true);
}
#[test]
fn unmapped_windows_release_tiles_and_can_remap() {
    exercise_mapping(false);
}
fn exercise_mapping(fullscreen: bool) {
    let runtime = tempfile::tempdir().unwrap();
    let mut server = crate::support::with_layout(
        runtime.path(),
        if fullscreen { "fullscreen" } else { "tiling" },
    );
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
    let check_ids = |count, next| {
        let (status, bytes) = req(serde_json::json!({"op":"read","path":"/output/info"}));
        assert_eq!(status, 0);
        let state = serde_json::from_slice::<serde_json::Value>(&bytes).unwrap();
        assert_eq!(state["window_count"], count);
        assert_eq!(state["next_window_id"], next);
    };
    check_ids(0, 1);
    let info = |id| {
        let (status, bytes) =
            req(serde_json::json!({"op":"read","path":format!("/windows/{id}/info")}));
        assert_eq!(status, 0);
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };
    let mut windows = vec![];
    if !fullscreen {
        state.paused.insert(1);
    }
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
    check_ids(2, 3);
    if fullscreen {
        assert_eq!(state.sizes, [(128, 48); 2]);
        assert!(state.closes > 0);
        assert_eq!(info(1)["focused"], true);
        return;
    }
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
    check_ids(1, 3);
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

#[test]
fn named_instances_share_a_runtime_but_not_sockets() {
    let dir = tempfile::tempdir().unwrap();
    let command = |name: &str| {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_rrwl"));
        cmd.env("XDG_RUNTIME_DIR", dir.path())
            .env("RRWL_INSTANCE", name)
            .env_remove("RRWL_LAYOUT")
            .env_remove("RRWL_SOCKET")
            .env_remove("RRWL_9P_SOCKET");
        cmd
    };
    for invalid in ["", "../bad", "a/b", &"a".repeat(33)] {
        let output = command(invalid).args(["ls", "/"]).output().unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("RRWL_INSTANCE"));
    }
    let mut servers = Vec::new();
    for (name, width) in [("one", "64"), ("two", "96")] {
        let server =
            crate::support::Server(command(name).args(["serve", width, "48"]).spawn().unwrap());
        servers.push((name, width, server));
    }
    for (name, width, mut server) in servers {
        let start = std::time::Instant::now();
        let info = loop {
            let out = command(name)
                .args(["read", "/output/info"])
                .output()
                .unwrap();
            if out.status.success() {
                break serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap();
            }
            assert!(start.elapsed().as_secs() < 5);
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert_eq!(info["width"], width.parse::<u32>().unwrap());
        let display = format!("wayland-rrwl-{name}");
        assert_eq!(info["wayland_display"], display);
        for path in [display, format!("rrwl-{name}/fs.sock")] {
            std::os::unix::net::UnixStream::connect(dir.path().join(path)).unwrap();
        }
        assert!(
            command(name)
                .args(["write", "/ctl", "quit"])
                .status()
                .unwrap()
                .success()
        );
        crate::support::wait_exit(&mut server);
    }
}
