use rrwl::{compositor, launch, transport, vfs};

use anyhow::{Context, Result, bail};
use std::{
    io::{Read, Write},
    path::PathBuf,
};
use vfs::Request;

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "help".into());
    if command == "help" || command == "--help" {
        println!(
            "rrwl serve [WIDTH HEIGHT]\nrrwl watch\nrrwl stream PATH [FPS]\nrrwl ls PATH\nrrwl read PATH\nrrwl write PATH [DATA] (otherwise stdin)\n\nRRWL_SOCKET overrides $XDG_RUNTIME_DIR/rrwl/control.sock.\nRRWL_9P_SOCKET overrides $XDG_RUNTIME_DIR/rrwl/fs.sock.\nRRWL_LAYOUT=fullscreen accepts one mapped toplevel.\nRRWL_RENDER_NODE=/dev/dri/renderD128 enables offscreen GLES and linear DMA-BUF.\nRRWL_INSTANCE=NAME selects rrwl-NAME and wayland-rrwl-NAME.\nBy default serve creates $XDG_RUNTIME_DIR/rrwl (0700) and wayland-rrwl."
        );
        println!("rrwl run [--xwayland] -- PROGRAM [ARG ...]");
        return Ok(());
    }
    let runtime =
        PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR must be set")?);
    let instance = compositor::instance_name()?;
    let socket = std::env::var_os("RRWL_SOCKET")
        .map(PathBuf::from)
        .unwrap_or_else(|| runtime.join(instance).join("control.sock"));
    if command == "run" {
        use std::sync::{Arc, atomic::AtomicBool};
        let mut args = args.peekable();
        let mode = if args.next_if(|a| a == "--xwayland").is_some() {
            launch::Mode::Xwayland
        } else {
            launch::Mode::Wayland
        };
        anyhow::ensure!(
            args.next().as_deref() == Some("--"),
            "rrwl run [--xwayland] -- PROGRAM [ARG ...]"
        );
        let mut app = std::process::Command::new(args.next().context("missing program")?);
        app.args(args);
        let stop = Arc::new(AtomicBool::new(false));
        for signal in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT] {
            signal_hook::flag::register(signal, stop.clone())?;
        }
        let code = launch::run(&socket, mode, &mut app, &stop)?;
        std::process::exit(code);
    }
    if command == "serve" {
        let width = args.next().map(|s| s.parse()).transpose()?.unwrap_or(1280);
        let height = args.next().map(|s| s.parse()).transpose()?.unwrap_or(720);
        anyhow::ensure!(args.next().is_none(), "unexpected argument");
        return compositor::run(&runtime, &socket, width, height);
    }
    if command == "watch" || command == "stream" {
        let request = if command == "watch" {
            Request::Watch
        } else {
            Request::Stream {
                path: args.next().context("missing frame.rgba path")?,
                fps: args.next().map(|s| s.parse()).transpose()?.unwrap_or(30),
            }
        };
        anyhow::ensure!(args.next().is_none(), "unexpected argument");
        return transport::follow(&socket, &request, std::io::stdout().lock());
    }
    let path = args.next().context("missing absolute namespace path")?;
    let request = match command.as_str() {
        "ls" => Request::List { path },
        "read" => Request::Read { path },
        "write" => {
            let data = match args.next() {
                Some(s) => s,
                None => {
                    let mut s = String::new();
                    std::io::stdin().take(65537).read_to_string(&mut s)?;
                    s
                }
            };
            Request::Write { path, data }
        }
        _ => bail!("unknown command: {command}"),
    };
    anyhow::ensure!(args.next().is_none(), "unexpected argument");
    std::io::stdout().write_all(&transport::call(&socket, &request)?)?;
    Ok(())
}
