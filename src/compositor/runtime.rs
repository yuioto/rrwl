use super::{App, ClientState};
use crate::transport;
use anyhow::{Result, ensure};
use smithay::{
    backend::renderer::pixman::PixmanRenderer,
    desktop::utils::send_frames_surface_tree,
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
    time::{Duration, Instant},
};

pub fn run(runtime: &Path, socket: &Path, width: i32, height: i32) -> Result<()> {
    ensure!(
        (1..=4096).contains(&width) && (1..=4096).contains(&height),
        "output dimensions must be between 1 and 4096"
    );
    let interrupted = Arc::new(std::sync::atomic::AtomicBool::new(false));
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register(signal, interrupted.clone())?;
    }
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
    let mut control = transport::Server::bind(socket)?;
    let ninep_path = std::env::var_os("RRWL_9P_SOCKET")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| private.join("fs.sock"));
    let mut ninep = crate::ninep::Server::bind(&ninep_path)?;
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
    while app.running && !interrupted.load(std::sync::atomic::Ordering::Relaxed) {
        for _ in 0..32 {
            let Some(stream) = listener.accept()? else {
                break;
            };
            dh.insert_client(stream, Arc::new(ClientState::default()))?;
        }
        display.dispatch_clients(&mut app)?;
        control.poll(&mut app)?;
        ninep.poll(&mut app)?;
        let frame_time = app.start.elapsed();
        for window in app.windows.iter().filter(|w| w.mapped) {
            // Every managed surface belongs to the single virtual output.
            send_frames_surface_tree(
                window.surface.wl_surface(),
                &app.output,
                frame_time,
                None,
                |_, _| Some(app.output.clone()),
            );
        }
        display.flush_clients()?;
        std::thread::sleep(Duration::from_millis(16));
    }
    Ok(())
}
