use super::{App, ClientState};
use crate::transport;
use anyhow::{Result, ensure};
use smithay::{
    backend::renderer::pixman::PixmanRenderer,
    input::SeatState,
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::wayland_server::{Display, ListeningSocket},
    utils::Transform,
    wayland::{
        compositor::CompositorState, selection::data_device::DataDeviceState,
        shell::xdg::XdgShellState, shm::ShmState,
    },
};
use std::{
    collections::BTreeSet,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::Path,
    sync::Arc,
    time::Instant,
};

pub fn run(runtime: &Path, socket: &Path, width: i32, height: i32) -> Result<()> {
    ensure!(
        (1..=4096).contains(&width) && (1..=4096).contains(&height),
        "output dimensions must be between 1 and 4096"
    );
    let private = runtime.join("rrwl");
    match std::fs::DirBuilder::new().mode(0o700).create(&private) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    let meta = std::fs::symlink_metadata(&private)?;
    ensure!(
        meta.is_dir()
            && meta.mode() & 0o077 == 0
            && meta.uid() == std::fs::metadata(runtime)?.uid(),
        "rrwl runtime directory must be private and owned by runtime owner"
    );
    let mut event_loop = smithay::reexports::calloop::EventLoop::<bool>::try_new()?;
    let handle = event_loop.handle();
    let signals = crate::readiness::Shutdown::new(&handle)?;
    let mut control = transport::Server::bind(socket, handle.clone())?;
    let ninep_path = std::env::var_os("RRWL_9P_SOCKET")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| private.join("fs.sock"));
    let mut ninep = crate::ninep::Server::bind(&ninep_path, handle.clone())?;
    let mut display = Display::<App>::new()?;
    let mut dh = display.handle();
    let listener = ListeningSocket::bind("wayland-rrwl")?;
    let output = Output::new(
        "headless-0".into(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "rrwl".into(),
            model: "headless".into(),
        },
    );
    output.create_global::<App>(&dh);
    let mode = Mode {
        size: (width, height).into(),
        refresh: 60000,
    };
    output.change_current_state(
        Some(mode),
        Some(Transform::Normal),
        None,
        Some((0, 0).into()),
    );
    output.set_preferred(mode);
    let mut seat_state = SeatState::new();
    let mut seat = seat_state.new_wl_seat(&dh, "filesystem");
    seat.add_keyboard(Default::default(), 200, 25)?;
    seat.add_pointer();
    let mut app = App {
        compositor_state: CompositorState::new::<App>(&dh),
        xdg_shell_state: XdgShellState::new::<App>(&dh),
        shm_state: ShmState::new::<App>(&dh, vec![]),
        data_device_state: DataDeviceState::new::<App>(&dh),
        seat_state,
        seat,
        output,
        windows: vec![],
        next_id: 1,
        focused: None,
        pointer_window: None,
        pressed_buttons: BTreeSet::new(),
        size: (width, height),
        start: Instant::now(),
        running: true,
        renderer: PixmanRenderer::new()?,
    };
    eprintln!(
        "WAYLAND_DISPLAY=wayland-rrwl; RRWL_SOCKET={}",
        socket.display()
    );
    let _listener_watch = crate::readiness::Watch::new(&listener, &handle)?;
    let _display_watch = crate::readiness::Watch::new(&display, &handle)?;
    let mut frames = super::scheduling::Frames::new();
    let mut frame_due = false;
    while app.running && !signals.interrupted() {
        for _ in 0..32 {
            let Some(stream) = listener.accept()? else {
                break;
            };
            dh.insert_client(stream, Arc::new(ClientState::default()))?;
        }
        display.dispatch_clients(&mut app)?;
        control.poll(&mut app)?;
        ninep.poll(&mut app)?;
        frames.update(&app, &handle, frame_due)?;
        frame_due = false;
        display.flush_clients()?;
        if app.running {
            let timeout = control
                .deadline()
                .into_iter()
                .chain(ninep.deadline())
                .min()
                .map(|deadline| deadline.saturating_duration_since(Instant::now()));
            event_loop.dispatch(timeout, &mut frame_due)?;
        }
    }
    Ok(())
}
