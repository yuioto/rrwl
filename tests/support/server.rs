use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

pub(crate) struct Server(pub(crate) Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
pub(crate) fn request(runtime: &std::path::Path, value: serde_json::Value) -> (u8, Vec<u8>) {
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
pub(crate) fn start_server(runtime: &std::path::Path) -> Server {
    with_layout(runtime, "tiling")
}
pub(crate) fn with_layout(runtime: &std::path::Path, layout: &str) -> Server {
    serve(
        Command::new(env!("CARGO_BIN_EXE_rrwl")),
        runtime,
        layout,
        ["128", "48"],
    )
}

pub(crate) fn serve(
    mut cmd: Command,
    runtime: &std::path::Path,
    layout: &str,
    dimensions: [&str; 2],
) -> Server {
    let mut server = Server(
        cmd.arg("serve")
            .args(dimensions)
            .env("XDG_RUNTIME_DIR", runtime)
            .env("RRWL_LAYOUT", layout)
            .env_remove("RRWL_INSTANCE")
            .env_remove("RRWL_SOCKET")
            .env_remove("RRWL_9P_SOCKET")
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

pub(crate) fn wait_exit(server: &mut Server) {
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
