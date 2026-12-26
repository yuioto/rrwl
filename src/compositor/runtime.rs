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

pub fn instance_name() -> Result<String> {
    let Some(id) = std::env::var_os("RRWL_INSTANCE") else {
        return Ok("rrwl".into());
    };
    let id = id
        .into_string()
        .map_err(|_| anyhow::anyhow!("invalid instance name"))?;
    ensure!(
        (1..=32).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
        "RRWL_INSTANCE must contain 1-32 ASCII letters, digits, - or _"
    );
    Ok(format!("rrwl-{id}"))
}

pub fn run(runtime: &Path, socket: &Path, width: i32, height: i32) -> Result<()> {
    ensure!(
        (1..=4096).contains(&width) && (1..=4096).contains(&height),
        "output dimensions must be between 1 and 4096"
    );
    let fullscreen = match std::env::var_os("RRWL_LAYOUT")
        .as_deref()
        .map(|s| s.to_str())
    {
        None | Some(Some("tiling")) => false,
        Some(Some("fullscreen")) => true,
        _ => anyhow::bail!("RRWL_LAYOUT must be tiling or fullscreen"),
    };
    let name = instance_name()?;
    let display_name = format!("wayland-{name}");
    let private = runtime.join(name);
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
    let _viewporter = smithay::wayland::viewporter::ViewporterState::new::<App>(&dh);
    let listener = ListeningSocket::bind(&display_name)?;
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
    let renderer = PixmanRenderer::new()?;
    let dmabuf_state = super::dmabuf::initialize(&dh, &renderer)?;
    let mut app = App {
        fullscreen,
        display_name,
        compositor_state: CompositorState::new::<App>(&dh),
        xdg_shell_state: XdgShellState::new::<App>(&dh),
        shm_state: ShmState::new::<App>(&dh, vec![]),
        dmabuf_state,
        data_device_state: DataDeviceState::new::<App>(&dh),
        seat_state,
        seat,
        output,
        windows: vec![],
        next_id: 1,
        window_revision: 0,
        focused: None,
        pointer_window: None,
        pressed_buttons: BTreeSet::new(),
        size: (width, height),
        start: Instant::now(),
        running: true,
        renderer,
    };
    eprintln!(
        "WAYLAND_DISPLAY={}; RRWL_SOCKET={}",
        app.display_name,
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
                .deadline(&app)
                .into_iter()
                .chain(ninep.deadline())
                .min()
                .map(|deadline| deadline.saturating_duration_since(Instant::now()));
            event_loop.dispatch(timeout, &mut frame_due)?;
        }
    }
    Ok(())
}
