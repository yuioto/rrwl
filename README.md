# rrwl

A headless Wayland tiling compositor controlled through a filesystem abstraction. It uses Rust 2024 and Smithay 0.7. Pixman is the default renderer. No GPU, monitor, input devices or FUSE mount permissions are required for software clients.

Windows occupy equal horizontal tiles in creation order on a single virtual output. Closing a window updates the layout. Window content is clipped to its tile. Both renderers accept `wl_shm` and compose on demand. A single-threaded calloop event loop dispatches socket requests as soon as they are ready. Frame callbacks use a separate 60 Hz deadline timer, enabled only while mapped surfaces have pending callbacks. Missed frame deadlines are skipped.

## Build and run

Requirements: Linux, Rust (tested with 1.99.1), pkg-config, and development files for libxkbcommon and Pixman. On Arch Linux, install `pkgconf libxkbcommon pixman`; on Debian/Ubuntu, install `pkg-config libxkbcommon-dev libpixman-1-dev`.

```sh
cargo build --release
# Use your existing XDG_RUNTIME_DIR, or create a private one without a login session:
export XDG_RUNTIME_DIR="$(mktemp -d)"
./target/release/rrwl serve 1280 720
```

In another shell with the same `XDG_RUNTIME_DIR`, start a native Wayland application that supports software rendering:

```sh
export WAYLAND_DISPLAY=wayland-rrwl
# Start your Wayland application here; enable its software rendering options if needed.
./target/release/rrwl ls /windows
./target/release/rrwl read /output/info
./target/release/rrwl read /output/frame.ppm > desktop.ppm
```

Each output dimension must be between 1 and 4096 pixels. The default is 1280 by 720. Once the mapped window count reaches the output width, additional windows trying to map receive a close request so every tile remains at least one pixel wide. Applications still need their own fonts and runtime dependencies.

### GPU clients and Xwayland

To run a hardware-rendered application, select a Linux DRM render node accessible to your user. The server loads EGL on demand and creates an offscreen OpenGL ES context on that device. The driver must support EGL device enumeration, DMA-BUF import and linear 32-bit color buffers. The server fails on an invalid device. Use the same GPU for the application.

```sh
# First terminal
RRWL_INSTANCE=play RRWL_LAYOUT=fullscreen RRWL_RENDER_NODE=/dev/dri/renderD128 \
  ./target/release/rrwl serve 1280 720

# Second terminal, with the same XDG_RUNTIME_DIR
export RRWL_INSTANCE=play
./target/release/rrwl read /output/info
./target/release/rrwl run --xwayland -- vkcube --wsi xcb
# Alternatively, run one native client
./target/release/rrwl run -- vkcube --wsi wayland
```

Replace the example command with a local foreground application. The native `run` command reads the selected output's size, Wayland socket and renderer. It sets the display environment on the child only. The optional `--xwayland` flag starts a rootful Xwayland with a private cookie and TCP listening disabled. Pixman sessions use shared memory. The X server exits when the foreground command exits. Programs that hand off to an existing desktop process may stay on their original display.

Rust launchers can keep a display alive across several processes. Use `rrwl::launch::ClientDisplay::connect(socket, Mode::Xwayland)` and call `display.configure(&mut command)` before each spawn. Keep the display handle until the last client exits, and poll `display.check()` for unexpected X server exits. The library leaves signal handling to its caller. A native Wayland client can use `Mode::Wayland` without installing Xwayland.

One Xwayland display appears as one rrwl window. Frame capture includes every visible X client on that display. Use a separate instance for each trusted workload. The helper does not start an X window manager. For automated input, verify the active window and image before sending events.

### Named instances

Set `RRWL_INSTANCE=one` for both the server and its CLI. Clients use
`WAYLAND_DISPLAY=wayland-rrwl-one`. The control and 9P sockets live in
`$XDG_RUNTIME_DIR/rrwl-one/` unless explicitly overridden. Names accept 1–32
ASCII letters, digits, hyphens or underscores. Each process has its own seat,
output and window IDs. Processes under the same UID still share trust.

For single-window automation use `RRWL_LAYOUT=fullscreen rrwl serve 1280 720`.
The first mapped toplevel receives the full output. Further toplevels are
asked to close until it unmaps. Use the default `tiling` for multi-window apps.

## Filesystem abstraction

`src/vfs.rs` defines the transport-independent `FileSystem` trait with `list`, `read`, and `write` operations. The paths below form a virtual namespace, **not actual directories on the host filesystem**. Access them with `rrwl ls/read/write`. The same namespace is also available through the 9P2000 service described below. A built-in POSIX/FUSE mount helper and file watching are not implemented.

| Path | Operation | Content |
| --- | --- | --- |
| `/` | list | Root directory |
| `/ctl` | write | `quit` for graceful shutdown |
| `/output` | list | Virtual output directory |
| `/output/info` | read | JSON with dimensions, refresh rate, Wayland socket name, layout, renderer, `window_count` including unmapped toplevels and `next_window_id` |
| `/output/frame.rgba` | read | RGBA8, top to bottom, stride = width × 4 |
| `/output/frame.ppm` | read | Binary P6 PPM of the composed output |
| `/windows` | list | Current toplevel IDs; increasing and never reused within a run |
| `/windows/ID` | list | Window directory |
| `/windows/ID/info` | read | JSON: ID, title, app_id, mapped state, tile geometry, focus |
| `/windows/ID/ctl` | write | `focus`, `release` (clear held inputs for this window), or `close` (request client shutdown) |
| `/windows/ID/input` | write | One keyboard or pointer event |
| `/windows/ID/frame.rgba` | read | RGBA8 of the mapped tile |
| `/windows/ID/frame.ppm` | read | Composed image of the window's tile |

On a dedicated fullscreen display a launcher can check for an empty output
and read the next ID in one snapshot before starting a client. This does
not reserve the ID. Keep unrelated clients off that display.

Paths must be absolute and canonical. Dot components, repeated slashes, and trailing slashes are rejected. Unknown paths, unsupported operations, and invalid input return errors. Reads return complete snapshots; each write handles one command, not a script. Generic window text extraction and text insertion are not available.

## Live subscriptions

Use a separate control connection for each consumer. For a 1280×720 output:

```sh
rrwl watch
rrwl stream /output/frame.rgba 30 | ffplay -f rawvideo -pixel_format rgba -video_size 1280x720 -framerate 30 -
rrwl bench --path /windows/1/frame.rgba --fps 60 --frames 120
```

`rrwl bench` defaults to 120 frames at 30 fps from `/output/frame.rgba`.
It reports the local delivery rate and median and maximum inter-frame times.
Repeated pixels count as frames, so this does not measure the application's
render rate. An explicit `RRWL_SOCKET` works without `XDG_RUNTIME_DIR`.

The CLI strips frame headers and stops if dimensions change. Native clients
send a single JSON line and keep the connection open for repeated responses
using the status/length framing below. Close the socket to unsubscribe.

* `{"op":"watch"}` sends an initial JSON snapshot and subsequent changes.
  Each object contains a monotonic `revision` within the server lifetime and
  a `windows` array of window info objects. Intermediate changes may coalesce.
  The CLI prints one object per line. Idle watchers have no periodic timer.
* `{"op":"stream","path":"/output/frame.rgba","fps":30}` accepts either
  RGBA path and 1–60 fps. Each successful payload begins with 24 bytes in
  network order: width (u32), height (u32), zero-based sequence (u64), and
  microseconds since subscription (u64, monotonic). Exactly width × height × 4
  pixel bytes follow. Timing measures compositor samples. Static content
  yields repeated pixels. An unmapped or removed target ends the stream with
  an error response.
* `{"op":"guard","window":1}` acknowledges with an empty success response.
  Keep that socket open while sending input on separate connections. On
  disconnect, including abrupt termination, rrwl releases this window's
  keys and pointer buttons and clears its pointer focus. Only one guard
  per window is allowed. This does not exclude other local input writers.
* Up to four subscriptions share the 16 connection slots. Each peer holds at
  most one pending response. Late consumers skip sample times. Rendering and
  pixel readback still run on the compositor thread. Use the benchmark to
  measure local delivery, including socket reads and excluding encoding.

## Input

Writing input files produces real `wl_keyboard` and `wl_pointer` events. Key codes use Linux evdev numbers (A is 30); the XKB offset of 8 is handled internally. Buttons use Linux BTN numbers (the left button is 272). The default XKB layout is US and can be configured through the standard `XKB_DEFAULT_*` environment variables.

```sh
./target/release/rrwl write /windows/1/ctl focus
./target/release/rrwl write /windows/1/input 'key 30 down'
./target/release/rrwl write /windows/1/input 'key 30 up'
./target/release/rrwl write /windows/1/input 'motion 20 30'
./target/release/rrwl write /windows/1/input 'button 272 down'
./target/release/rrwl write /windows/1/input 'button 272 up'
printf 'scroll 0 10\n' | ./target/release/rrwl write /windows/1/input
```

`motion X Y` uses logical coordinates within the tile, compensates for xdg window geometry offsets, and performs hit testing against surface and subsurface input regions. `scroll X Y` specifies horizontal and vertical continuous scroll values. Move the pointer into the target window's input region before sending buttons or scroll events. Key presses and button presses give keyboard focus to the target window. All callers share one seat; callers must pair presses with releases and coordinate concurrent controllers. Duplicate presses and releases without a matching press are rejected. Keyboard focus changes release all held keys before the next window receives focus. Unmapping or destroying a window releases its held input. Layout changes release pointer buttons and clear pointer focus, so callers must send a new motion before clicking again. While a button is held, motion must target the same window; release all buttons before moving to another window. Wayland implicit pointer grabs still apply within the target window.

## Transport and remote access

The default control socket is `$XDG_RUNTIME_DIR/rrwl/control.sock`. Its parent directory has mode 0700 and the socket has mode 0600. `RRWL_SOCKET` selects an alternative path whose parent directory must already exist. Startup uses a lock file to prevent duplicate instances and a nonblocking connection to probe existing sockets. Only stale sockets owned by the current user are reclaimed; active sockets, regular files, and symbolic links are preserved. `quit`, Ctrl-C, and SIGTERM clean up sockets. After SIGKILL or another abrupt exit, the next startup reclaims stale sockets. The control socket's `.lock` file remains on disk to avoid races between concurrent starters.

Each Unix socket connection handles one newline-terminated JSON request:

```json
{"op":"list","path":"/windows"}
{"op":"read","path":"/output/frame.ppm"}
{"op":"write","path":"/windows/1/input","data":"key 30 down"}
```

Responses contain a one-byte status (0 for success, 1 for error), a four-byte big-endian payload length, and the raw payload. Error payloads are UTF-8. Requests are limited to 64 KiB, with at most 16 concurrent connections and a five-second timeout for one-shot requests or each pending subscription response. Idle connections do not block the compositor. Access relies on Unix user permissions; there is no additional authentication.

Remote operations can use SSH authentication and encryption. Set the correct `XDG_RUNTIME_DIR` on the remote host:

```sh
ssh host 'XDG_RUNTIME_DIR=/run/user/1000 /path/to/rrwl ls /windows'
ssh host 'XDG_RUNTIME_DIR=/run/user/1000 /path/to/rrwl read /output/frame.ppm' > remote.ppm
printf 'key 30 down\n' | ssh host 'XDG_RUNTIME_DIR=/run/user/1000 /path/to/rrwl write /windows/1/input'
printf 'key 30 up\n' | ssh host 'XDG_RUNTIME_DIR=/run/user/1000 /path/to/rrwl write /windows/1/input'
```

This provides remote file operations and screenshots, not real-time video or Wayland socket forwarding. The 9P2000 adapter below exposes file operations directly to compatible clients; external FUSE adapters can expose it as a local mount.

### 9P2000 service

The compositor also serves the same namespace over a local Unix socket using a minimal 9P2000 protocol. The default path is `$XDG_RUNTIME_DIR/rrwl/fs.sock`; `RRWL_9P_SOCKET` overrides it. The socket is private to the runtime owner and is suitable for SSH forwarding.

The implementation supports `Tversion`, `Tattach`, `Twalk`, `Topen`, `Tread`, `Twrite`, `Tstat`, `Tclunk`, and `Tflush`. Authentication fids, alternate trees, create/remove operations, general metadata changes, and 9P2000.L extensions are unsupported. Pipelined requests are processed in wire order; flush acknowledges that preceding requests have already completed. Directory reads return encoded 9P stat entries. Regular files are snapshotted at `Topen`, so multiple reads see one consistent frame. Snapshots are bounded to 64 MiB total per session, with at most 128 fids, eight sessions, and a negotiated message size of 256–65536 bytes. Idle sessions remain open; stalled partial requests and responses time out after five seconds without progress. Each loop pass processes at most one request per session, giving other connections and Wayland dispatch a turn. Buffered requests wake the next pass immediately; pending responses enable write readiness only until they are sent.

A fid is invalidated when its window disappears. Only canonical paths in the existing virtual namespace are available. `/ctl` and window control/input files are write-only; `/output/info`, window info, and PPM or RGBA files are read-only. Command writes must be UTF-8 and start at offset zero. `OREAD`, `OWRITE`, and `OWRITE|OTRUNC` are supported; truncating command files is a no-op. Open a new fid to issue another command when a client advances its write offset. A limited `Twstat` also accepts zero-length truncation of command files, as required by shell redirection through mount adapters; all other metadata changes are rejected. A native kernel 9P mount has not been validated.

#### Mount with plan9port

On Linux, install [plan9port](https://github.com/9fans/plan9port), `fusermount`
(FUSE 2 compatibility tools), and `mountpoint`, and ensure your user can access
`/dev/fuse`. With rrwl already running:

```sh
mkdir -p /tmp/rrwl-mount
9pfuse -A 0 "unix!$XDG_RUNTIME_DIR/rrwl/fs.sock" /tmp/rrwl-mount
ls /tmp/rrwl-mount/windows
cat /tmp/rrwl-mount/output/info
cat /tmp/rrwl-mount/output/frame.ppm > desktop.ppm
# After a Wayland application has created window 1:
echo 'key 30 down' > /tmp/rrwl-mount/windows/1/input
echo 'key 30 up' > /tmp/rrwl-mount/windows/1/input
echo close > /tmp/rrwl-mount/windows/1/ctl
fusermount -u /tmp/rrwl-mount
rmdir /tmp/rrwl-mount
```

Validated with plan9port commit `1f1396913fb5372408f442ed26933f5ae4b399cd`.
Its adapter uses direct I/O for file contents; `-A 0` disables attribute caching.
Directory entry caching can still last one second. Reopen a file to obtain a new
snapshot. The adapter is an external tool, not a project dependency; running
rrwl or using its socket interfaces requires no FUSE installation.

For remote use, forward the socket over SSH and connect a 9P client to the forwarded Unix socket:

```sh
ssh -L /tmp/rrwl-fs.sock:/run/user/1000/rrwl/fs.sock host
# With the 9p command from plan9port installed:
9p -a unix!/tmp/rrwl-fs.sock ls /
9p -a unix!/tmp/rrwl-fs.sock read output/frame.ppm > remote.ppm
printf 'motion 20 30\n' | 9p -a unix!/tmp/rrwl-fs.sock write windows/1/input
```

## Current limitations

- One output, one workspace, horizontal tiling or a single fullscreen toplevel. No floating windows, decorations, window dragging, dynamic output resizing, or minimum-size negotiation.
- xdg toplevels and subsurfaces are supported. Popups are explicitly dismissed; menus and tooltips are unavailable.
- Keyboard and pointer input only. No touch, IME, clipboard file interface, gestures, or virtual device protocols.
- The optional [Linux DMA-BUF](https://wayland.app/protocols/linux-dmabuf-v1) path accepts a single linear plane at offset zero in ARGB, XRGB, ABGR or XBGR 8888. Client buffers are limited to 4096 pixels per dimension and a stride of 16384 bytes. Readback still copies pixels into CPU memory. Other modifiers, explicit synchronization, audio and encoding are outside the compositor.
- Namespace entries follow the toplevel lifecycle, while only mapped windows occupy tiles. Unmapped windows retain their IDs with `mapped: false` and zero-sized geometry; input, focus, and screenshot requests fail until they remap. Closing or unmapping the focused window focuses the last remaining mapped window.
- This prototype targets trusted local applications. Resource isolation against malicious Wayland clients and comprehensive desktop compatibility testing are not provided.

## Validation

The optional application tests start a private 1280×720 server. Cargo builds
rrwl for each run. Set `RRWL_BIN` to test a separate executable instead.

With a supported device and `vkcube` from Vulkan-Tools, run both tests below.
Each waits for the Vulkan client to finish and checks that the output
contains several distinct nonuniform frames. The second needs Xwayland and
checks that successive X clients keep the same rrwl window ID.

```sh
RRWL_RENDER_NODE=/dev/dri/renderD128 cargo test --release --test headless apps::vulkan_native -- --ignored --nocapture
RRWL_RENDER_NODE=/dev/dri/renderD128 cargo test --release --test headless apps::vulkan_xwayland -- --ignored --nocapture
```

After `cargo build --release`, run `scripts/check-video.sh` for an optional
end-to-end test with FFmpeg, mpv (`wlshm`), GNU timeout and awk.
It generates a silent 720p60 test pattern, plays it in a private Wayland
instance using `wp_viewporter`, checks for changing pixels and measures both
output and window delivery. No desktop display or FUSE mount is required.

Run `cargo test --release --test headless apps::chrome -- --ignored`
to test Chrome as a software-rendered Wayland client.
Set `CHROME` to a compatible executable
if `google-chrome-stable` is unavailable. It uses a temporary profile and
a local HTML page, checking a 720p frame, a click, the changed pixel color
and a keyboard event. No game, account or existing browser session is used.

```sh
cargo build --locked
cargo test --locked
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
```

For optional dependency checks, install the corresponding Cargo subcommands
and run `cargo audit`, `cargo machete` or `cargo outdated`.

Integration tests start a real headless server and wayland-client clients, submit shared-memory frames, and check two-window tiling, screenshot pixels with geometry offsets, keyboard and pointer events, invalid paths and input, retiling after window destruction, and shutdown cleanup. They also cover signal handling, restart recovery, and preservation of existing files and active listeners. Tests require permission to create local Unix sockets. Scheduling regressions check concurrent 9P, JSON, and Wayland roundtrips without frame pacing, and partial-request timeouts while no frame timer is active. The latency check uses a generous one-second budget for 128 local 9P reads; severely overloaded test hosts can exceed it.

The 9P adapter also has wire-level unit tests and socket tests against real Wayland windows. Interoperability was checked with `9fans.net/go/plan9/client` v0.0.7 (attach, walk, stat, directory/image reads, permissions, and command writes); this external client is not a project dependency.

The opt-in mount acceptance test uses ordinary `ls`, `cat`, and shell `echo`
commands against a temporary FUSE mount. It checks live window discovery,
metadata, screenshot pixels and refresh, actual Wayland keyboard/pointer events,
close delivery, window removal, and server shutdown:

```sh
RRWL_9PFUSE=/absolute/path/to/plan9port/bin/9pfuse \
  cargo test --test headless mounted_files -- --ignored --nocapture
```

This test needs the mount prerequisites above and is ignored by default.

## License

Licensed under either the [MIT License](LICENSE-MIT) or the [Apache License, Version 2.0](LICENSE-APACHE), at your option.

The original MIT copyright and permission notice for protocol handler scaffolding adapted from Smithay is retained at the top of `src/compositor/protocol.rs`. Preserve that notice when distributing the code under either project license. The project license choice does not imply an Apache-2.0 patent grant from the original Smithay authors. Dependencies remain subject to their own licenses.
