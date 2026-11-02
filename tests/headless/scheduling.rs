use crate::support::{Ninep, request, start_server};
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};
use wayland_client::Connection;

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
