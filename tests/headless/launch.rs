use crate::support::start_server;
use std::{path::Path, process::Command};

fn run(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rrwl"));
    cmd.env("XDG_RUNTIME_DIR", root)
        .env_remove("RRWL_INSTANCE")
        .env_remove("RRWL_SOCKET")
        .env("DISPLAY", ":998")
        .env("WAYLAND_DISPLAY", "wrong")
        .env("WAYLAND_SOCKET", "99")
        .env("XAUTHORITY", "wrong")
        .arg("run");
    cmd
}

#[test]
fn local_launch_preserves_argv_and_status_and_removes_host_display() {
    let root = tempfile::tempdir().unwrap();
    let _server = start_server(root.path());
    let status = run(root.path())
        .args([
            "--",
            "sh",
            "-ec",
            r#"test "$WAYLAND_DISPLAY" = "wayland-rrwl"
           test -z "${DISPLAY+x}${WAYLAND_SOCKET+x}${XAUTHORITY+x}"
           test "$1" = 'a b;$HOME'
           exit 17"#,
            "probe",
            "a b;$HOME",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(17));
}

#[test]
fn launch_cannot_fall_back_to_the_host_when_rrwl_is_missing() {
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().join("unexpected");
    let result = run(root.path())
        .args(["--", "touch"])
        .arg(&marker)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(!marker.exists());
}
