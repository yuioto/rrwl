# rrwl

A headless Wayland tiling compositor controlled through a filesystem abstraction. Built with Rust 2024, Smithay 0.7 (based on wayland-rs), and Pixman software rendering. No GPU, monitor, input devices, or FUSE mount permissions are required.

This is a minimal implementation, not a complete desktop environment. Windows occupy equal horizontal tiles in creation order on a single virtual output. Closing a window updates the layout. Window content is clipped to its tile. Clients submit frames through `wl_shm`; software composition runs on screenshot reads. The server dispatches protocol events and frame callbacks approximately every 16 ms.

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

Each output dimension must be between 1 and 4096 pixels. The default is 1280 by 720. Once the mapped window count reaches the output width, additional windows trying to map receive a close request so every tile remains at least one pixel wide. Applications still need their own fonts, runtime dependencies, and software rendering support. Compatibility with every desktop toolkit is not guaranteed.

## Filesystem abstraction

`src/vfs.rs` defines the transport-independent `FileSystem` trait with `list`, `read`, and `write` operations. The paths below form a virtual namespace, **not actual directories on the host filesystem**. Access them with `rrwl ls/read/write`. POSIX mounts, FUSE, 9P, open/seek, and file watching are not implemented.

| Path | Operation | Content |
| --- | --- | --- |
| `/` | list | Root directory |
| `/ctl` | write | `quit` for graceful shutdown |
| `/output` | list | Virtual output directory |
| `/output/info` | read | JSON: dimensions, refresh rate, Wayland socket name |
| `/output/frame.ppm` | read | Binary P6 PPM of the composed output |
| `/windows` | list | Current toplevel IDs; increasing and never reused within a run |
| `/windows/ID` | list | Window directory |
| `/windows/ID/info` | read | JSON: ID, title, app_id, mapped state, tile geometry, focus |
| `/windows/ID/ctl` | write | `focus` or `close` (request client shutdown) |
| `/windows/ID/input` | write | One keyboard or pointer event |
| `/windows/ID/frame.ppm` | read | Composed image of the window's tile |

Paths must be absolute and canonical. Dot components, repeated slashes, and trailing slashes are rejected. Unknown paths, unsupported operations, and invalid input return errors. Reads return complete snapshots; each write handles one command, not a script. Generic window text extraction and text insertion are not available.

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

Responses contain a one-byte status (0 for success, 1 for error), a four-byte big-endian payload length, and the raw payload. Error payloads are UTF-8. Requests are limited to 64 KiB, with at most 16 concurrent connections and a five-second total connection timeout. Idle connections do not block the compositor. Access relies on Unix user permissions; there is no additional authentication.

Remote operations can use SSH authentication and encryption. Set the correct `XDG_RUNTIME_DIR` on the remote host:

```sh
ssh host 'XDG_RUNTIME_DIR=/run/user/1000 /path/to/rrwl ls /windows'
ssh host 'XDG_RUNTIME_DIR=/run/user/1000 /path/to/rrwl read /output/frame.ppm' > remote.ppm
printf 'key 30 down\n' | ssh host 'XDG_RUNTIME_DIR=/run/user/1000 /path/to/rrwl write /windows/1/input'
printf 'key 30 up\n' | ssh host 'XDG_RUNTIME_DIR=/run/user/1000 /path/to/rrwl write /windows/1/input'
```

This provides remote file operations and screenshots, not real-time video or Wayland socket forwarding. FUSE or 9P adapters can be added to the same filesystem abstraction later.

## Current limitations

- One output, one workspace, equal horizontal tiles. No floating windows, decorations, window dragging, dynamic output resizing, or minimum-size negotiation.
- xdg toplevels and subsurfaces are supported. Popups are explicitly dismissed; menus and tooltips are unavailable.
- Keyboard and pointer input only. No touch, IME, clipboard file interface, gestures, or virtual device protocols.
- Software frames use `wl_shm`. No linux-dmabuf advertisement, Xwayland, GPU rendering, audio, video encoding, or native network service.
- Namespace entries follow the toplevel lifecycle, while only mapped windows occupy tiles. Unmapped windows retain their IDs with `mapped: false` and zero-sized geometry; input, focus, and screenshot requests fail until they remap. Closing or unmapping the focused window focuses the last remaining mapped window.
- This prototype targets trusted local applications. Resource isolation against malicious Wayland clients and comprehensive desktop compatibility testing are not provided.

## Validation

```sh
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

Integration tests start a real headless server and wayland-client clients, submit shared-memory frames, and check two-window tiling, screenshot pixels with geometry offsets, keyboard and pointer events, invalid paths and input, retiling after window destruction, and shutdown cleanup. They also cover signal handling, restart recovery, and preservation of existing files and active listeners. Tests require permission to create local Unix sockets.

## License

Licensed under either the [MIT License](LICENSE-MIT) or the [Apache License, Version 2.0](LICENSE-APACHE), at your option.

The original MIT copyright and permission notice for protocol handler scaffolding adapted from Smithay is retained at the top of `src/compositor/protocol.rs`. Preserve that notice when distributing the code under either project license. The project license choice does not imply an Apache-2.0 patent grant from the original Smithay authors. Dependencies remain subject to their own licenses.
