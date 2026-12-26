#!/usr/bin/env python3
"""Run a local command in an authenticated rootful Xwayland on an existing rrwl."""

import json
import os
import select
import signal
import socket
import struct
import subprocess as sp
import sys
import tempfile
from pathlib import Path


def authority(path):
    # FamilyLocal and a blank display number allow -displayfd to pick a free one.
    fields = [socket.gethostname().encode(), b"", b"MIT-MAGIC-COOKIE-1", os.urandom(16)]
    path.write_bytes(
        struct.pack(">H", 256)
        + b"".join(struct.pack(">H", len(field)) + field for field in fields)
    )


def run(command, folder):
    rrwl = os.getenv(
        "RRWL_BIN", str(Path(__file__).resolve().parents[1] / "target/release/rrwl")
    )
    info = json.loads(sp.check_output([rrwl, "read", "/output/info"], timeout=5))
    auth = folder / "Xauthority"
    authority(auth)
    env = dict(
        os.environ, WAYLAND_DISPLAY=info["wayland_display"], XAUTHORITY=str(auth)
    )
    for name in ("WAYLAND_SOCKET", "DISPLAY"):
        env.pop(name, None)
    size = f"{info['width']}x{info['height']}"
    args = [
        "Xwayland",
        # A launcher may close its last X connection before the game connects.
        # Keep the root surface (and its pinned rrwl window ID) across that gap.
        "-noreset",
        "-geometry",
        size,
        "-nolisten",
        "tcp",
        "-auth",
        auth,
        "-displayfd",
        "1",
    ]
    if info.get("renderer") != "gles":
        args.append("-shm")
    server = sp.Popen(args, env=env, stdout=sp.PIPE)
    app = None
    try:
        if not select.select([server.stdout], [], [], 10)[0]:
            raise TimeoutError("Xwayland startup")
        number = server.stdout.readline().strip()
        if not number.isdigit() or server.poll() is not None:
            raise RuntimeError("Xwayland did not start")
        env.update(
            DISPLAY=":" + number.decode(),
            XDG_SESSION_TYPE="x11",
            GDK_BACKEND="x11",
            QT_QPA_PLATFORM="xcb",
            SDL_VIDEODRIVER="x11",
        )
        app = sp.Popen(command, env=env)
        while server.poll() is None:
            try:
                return app.wait(timeout=0.3)
            except sp.TimeoutExpired:
                pass
        raise RuntimeError("Xwayland disconnected")
    finally:
        for process in (app, server):
            if process and process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except sp.TimeoutExpired:
                    process.kill()
                    process.wait()


if __name__ == "__main__":
    if len(sys.argv) < 2 or sys.argv[1] in ("-h", "--help"):
        print("usage: with-xwayland.py COMMAND [ARG ...]")
        raise SystemExit(2 if len(sys.argv) < 2 else 0)
    signal.signal(signal.SIGTERM, signal.default_int_handler)
    try:
        with tempfile.TemporaryDirectory() as directory:
            raise SystemExit(run(sys.argv[1:], Path(directory)))
    except KeyboardInterrupt:
        raise SystemExit(130)
