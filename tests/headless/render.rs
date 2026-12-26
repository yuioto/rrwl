use crate::support::{Ninep, State, request, start_server};
use std::{os::unix::net::UnixStream, time::Duration};
use wayland_client::Connection;
use wayland_client::protocol::wl_keyboard;

#[test]
fn real_clients_render_tile_and_receive_filesystem_input() {
    let runtime = tempfile::tempdir().unwrap();
    let mut server = start_server(runtime.path());
    let stream = UnixStream::connect(runtime.path().join("wayland-rrwl")).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let conn = Connection::from_socket(stream).unwrap();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    let mut state = State::default();
    queue.roundtrip(&mut state).unwrap();
    let gpu = std::env::var_os("RRWL_RENDER_NODE").is_some();
    assert_eq!(state.dmabuf, gpu);
    let (status, data) = request(
        runtime.path(),
        serde_json::json!({"op":"read","path":"/output/info"}),
    );
    assert_eq!(status, 0);
    let info: serde_json::Value = serde_json::from_slice(&data).unwrap();
    assert_eq!(info["renderer"], if gpu { "gles" } else { "pixman" });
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
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while state.frames < 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "frame callback timed out"
        );
        queue.roundtrip(&mut state).unwrap();
        std::thread::sleep(Duration::from_millis(1));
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
    for (path, width, color) in [
        ("/output/frame.rgba", 128, [255, 0, 0, 255]),
        ("/windows/2/frame.rgba", 64, [0, 255, 0, 255]),
    ] {
        let (status, frame) = req(serde_json::json!({"op":"read","path":path}));
        assert_eq!(status, 0);
        assert_eq!(frame.len(), width * 48 * 4);
        assert_eq!(&frame[..4], &color);
        let bottom = (width * 48 - 1) * 4;
        assert_eq!(&frame[bottom..], &[255, 128, 0, 255]);
    }
    // Crop the blue border pixel and scale it across the first surface.
    let viewport = state
        .viewporter
        .as_ref()
        .unwrap()
        .get_viewport(&state.surfaces[0], &qh, ());
    viewport.set_source(0., 0., 1., 1.);
    viewport.set_destination(68, 52);
    state.surfaces[0].commit();
    queue.roundtrip(&mut state).unwrap();
    let (status, pixels) = req(serde_json::json!({"op":"read","path":"/windows/1/frame.rgba"}));
    assert_eq!(status, 0);
    let middle = (24 * 64 + 32) * 4;
    assert!(
        pixels[middle + 2] > 240,
        "scaled blue pixel: {:?}",
        &pixels[middle..middle + 4]
    );
    viewport.destroy();
    state.surfaces[0].commit();
    queue.roundtrip(&mut state).unwrap();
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
    let ninep = std::cell::RefCell::new(Ninep::connect(runtime.path()));
    let raw = ninep.borrow_mut().open("/windows/2/frame.rgba", 0).unwrap();
    assert_eq!(
        ninep.borrow_mut().read(raw, 0, 4).unwrap(),
        [0, 255, 0, 255]
    );
    ninep.borrow_mut().clunk(raw).unwrap();
    let snapshot = ninep.borrow_mut().open("/windows/2/frame.ppm", 0).unwrap();
    let initial = ninep.borrow_mut().read(snapshot, 0, 8192).unwrap();
    assert!(initial.starts_with(b"P6\n64 48\n255\n"));
    assert!(ninep.borrow_mut().open("/output/info", 1).is_err());
    let write_input = |id, data| {
        u8::from(
            ninep
                .borrow_mut()
                .write(&format!("/windows/{id}/input"), data)
                .is_err(),
        )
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
    let release = |id| {
        req(serde_json::json!({"op":"write","path":format!("/windows/{id}/ctl"),"data":"release"}))
            .0
    };
    assert_eq!(release(2), 0);
    assert_eq!(write_input(1, "button 272 down"), 1);
    assert_eq!(write_input(1, "key 42 down"), 1);
    assert_eq!(release(1), 0);
    assert_eq!(release(1), 0);
    queue.roundtrip(&mut state).unwrap();
    assert_eq!(state.depressed_modifiers, 0);
    let guard_request = serde_json::json!({"op":"guard","window":1});
    let mut guard = UnixStream::connect(runtime.path().join("rrwl/control.sock")).unwrap();
    guard
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    writeln!(guard, "{guard_request}").unwrap();
    let mut header = [1; 5];
    guard.read_exact(&mut header).unwrap();
    assert_eq!(header, [0; 5]);
    assert_eq!(req(guard_request).0, 1);
    assert_eq!(req(serde_json::json!({"op":"guard","window":999})).0, 1);
    assert_eq!(write_input(1, "motion 10 10"), 0);
    assert_eq!(write_input(1, "button 272 down"), 0);
    assert_eq!(write_input(1, "key 42 down"), 0);
    queue.roundtrip(&mut state).unwrap();
    assert_ne!(state.depressed_modifiers, 0);
    let before = state.button_releases;
    drop(guard);
    // A different socket cannot acknowledge this disconnect. Wait for the
    // actual release on the Wayland client, without another control request.
    let deadline = std::time::Instant::now() + Duration::from_secs(1);
    loop {
        queue.roundtrip(&mut state).unwrap();
        if state.button_releases != before {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "input guard did not release"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(state.button_releases, before + 1);
    assert_eq!(state.depressed_modifiers, 0);
    assert_eq!(write_input(1, "motion 10 10"), 0);
    assert_eq!(write_input(1, "button 272 down"), 0);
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
    assert_eq!(ninep.borrow_mut().read(snapshot, 0, 8192).unwrap(), initial);
    let tail = ninep
        .borrow_mut()
        .read(snapshot, initial.len() as u64, 8192)
        .unwrap();
    assert_eq!(
        initial.len() + tail.len(),
        b"P6\n64 48\n255\n".len() + 64 * 48 * 3
    );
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
    use std::io::{Read, Write};
    let mut watcher = UnixStream::connect(runtime.path().join("rrwl/control.sock")).unwrap();
    watcher
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    watcher.write_all(b"{\"op\":\"watch\"}\n").unwrap();
    let mut next = || {
        let mut head = [0; 5];
        watcher.read_exact(&mut head).unwrap();
        assert_eq!(head[0], 0);
        let mut bytes = vec![0; u32::from_be_bytes(head[1..].try_into().unwrap()) as usize];
        watcher.read_exact(&mut bytes).unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };
    let before = next();
    assert_eq!(before["windows"].as_array().unwrap().len(), 2);
    windows[1].0.destroy();
    windows[1].1.destroy();
    state.surfaces[1].destroy();
    for _ in 0..3 {
        queue.roundtrip(&mut state).unwrap();
    }
    let after = next();
    assert!(after["revision"].as_u64() > before["revision"].as_u64());
    assert_eq!(after["windows"].as_array().unwrap().len(), 1);
    assert_eq!(after["windows"][0]["width"], 128);
    assert_eq!(state.sizes[0], (128, 48));
    assert!(ninep.borrow_mut().read(snapshot, 0, 1).is_err());
    ninep.borrow_mut().clunk(snapshot).unwrap();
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
