use crate::support::{Ninep, request, start_server};
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};
use wayland_client::Connection;

#[test]
fn bench_accepts_an_explicit_socket_without_a_login_session() {
    let dir = tempfile::tempdir().unwrap();
    let _server = start_server(dir.path());
    let bench = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_rrwl"))
            .env_clear()
            .env("RRWL_SOCKET", dir.path().join("rrwl/control.sock"))
            .arg("bench")
            .args(args)
            .output()
            .unwrap()
    };
    let result = bench(&["--frames=3", "--fps", "60"]);
    assert!(result.status.success(), "{result:?}");
    let report = String::from_utf8(result.stdout).unwrap();
    assert!(report.starts_with("128x48 3 frames, "));
    assert!(report.contains(" fps, median ") && report.contains(" ms, max "));
    for invalid in [
        ["--frames", "1"],
        ["--fps", "61"],
        ["--path", "/output/info"],
        ["--path", "/windows/999/frame.rgba"],
    ] {
        assert!(!bench(&invalid).status.success(), "{invalid:?}");
    }
}

#[test]
fn filesystem_roundtrips_do_not_wait_for_frames_or_starve_wayland() {
    let runtime = tempfile::tempdir().unwrap();
    let _server = start_server(runtime.path());
    let mut ninep = Ninep::connect(runtime.path());
    let fid = ninep.open("/output/info", 0).unwrap();
    let stream = UnixStream::connect(runtime.path().join("wayland-rrwl")).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let connection = Connection::from_socket(stream).unwrap();
    let start = Instant::now();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for _ in 0..128 {
                assert!(!ninep.read(fid, 0, 4096).unwrap().is_empty());
            }
        });
        scope.spawn(|| {
            for _ in 0..64 {
                assert_eq!(
                    request(runtime.path(), serde_json::json!({"op":"list","path":"/"})).0,
                    0
                );
            }
        });
        for _ in 0..64 {
            connection.roundtrip().unwrap();
        }
    });
    let elapsed = start.elapsed();
    eprintln!("128 9P reads with concurrent JSON and Wayland roundtrips: {elapsed:?}");
    // The former one-request-per-16-ms loop needs over two seconds for 128 reads.
    // Allow generous scheduling overhead instead of asserting sub-ms latency.
    assert!(
        elapsed < Duration::from_secs(1),
        "requests remain frame-paced: {elapsed:?}"
    );
}

#[test]
fn partial_requests_expire_without_periodic_frame_wakeups() {
    let runtime = tempfile::tempdir().unwrap();
    let _server = start_server(runtime.path());
    let mut idle = Ninep::connect(runtime.path());
    let fid = idle.open("/output/info", 0).unwrap();
    let mut partial = UnixStream::connect(runtime.path().join("rrwl/fs.sock")).unwrap();
    let mut control = UnixStream::connect(runtime.path().join("rrwl/control.sock")).unwrap();
    partial
        .set_read_timeout(Some(Duration::from_secs(7)))
        .unwrap();
    control
        .set_read_timeout(Some(Duration::from_secs(7)))
        .unwrap();
    partial.write_all(&[32, 0]).unwrap();
    control.write_all(b"{").unwrap();
    let mut byte = [0];
    assert_eq!(partial.read(&mut byte).unwrap(), 0);
    assert_eq!(control.read(&mut byte).unwrap(), 0);
    // An idle persistent session has no timeout until a request is partially received.
    assert!(!idle.read(fid, 0, 4096).unwrap().is_empty());
}

#[test]
fn timed_frames_are_bounded_and_share_the_control_socket() {
    use std::io::{Read, Write};
    let dir = tempfile::tempdir().unwrap();
    let _server = crate::support::start_server(dir.path());
    let subscribe = |fps: u32| {
        let mut s =
            std::os::unix::net::UnixStream::connect(dir.path().join("rrwl/control.sock")).unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        writeln!(
            s,
            "{}",
            serde_json::json!({"op":"stream","path":"/output/frame.rgba","fps":fps})
        )
        .unwrap();
        s
    };
    for invalid in [0, 61] {
        let mut status = [0];
        subscribe(invalid).read_exact(&mut status).unwrap();
        assert_eq!(status, [1]);
    }
    let mut stream = subscribe(30);
    let mut previous = 0;
    for seq in 0u64..4 {
        let mut header = [0; 5];
        stream.read_exact(&mut header).unwrap();
        assert_eq!(header[0], 0);
        let len = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
        assert_eq!(len, 128 * 48 * 4 + 24);
        let mut data = vec![0; len];
        stream.read_exact(&mut data).unwrap();
        let meta = &data[..24];
        assert_eq!(meta[..4], 128u32.to_be_bytes());
        assert_eq!(meta[4..8], 48u32.to_be_bytes());
        assert_eq!(meta[8..16], seq.to_be_bytes());
        let time = u64::from_be_bytes(meta[16..].try_into().unwrap());
        if seq > 0 {
            assert!(time - previous >= 33000);
        }
        previous = time;
    }
    let _blocked: Vec<_> = (0..3).map(|_| subscribe(60)).collect();
    std::thread::sleep(std::time::Duration::from_millis(100));
    let mut status = [0];
    subscribe(1).read_exact(&mut status).unwrap();
    assert_eq!(status, [1]);
    assert_eq!(
        crate::support::request(dir.path(), serde_json::json!({"op":"list","path":"/"})).0,
        0
    );
}
