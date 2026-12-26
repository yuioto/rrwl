#!/usr/bin/env python3
"""Verify changing pixels from a native Vulkan client on a private rrwl output."""

import argparse
import os
import resource
import subprocess as sp
import tempfile
import time
from pathlib import Path

RRWL = Path(os.getenv("RRWL_BIN", "target/release/rrwl")).resolve()


def check(root, xwayland):
    env = dict(
        os.environ,
        XDG_RUNTIME_DIR=str(root),
        RRWL_INSTANCE="gpu",
        RRWL_LAYOUT="fullscreen",
        WAYLAND_DISPLAY="wayland-rrwl-gpu",
    )
    for key in ("DISPLAY", "WAYLAND_SOCKET", "RRWL_SOCKET", "RRWL_9P_SOCKET"):
        env.pop(key, None)
    if not env.get("RRWL_RENDER_NODE"):
        raise SystemExit(
            "Set RRWL_RENDER_NODE to the DRM render node for the client GPU"
        )
    server = sp.Popen([RRWL, "serve", "1280", "720"], env=env)
    cube = None
    try:
        deadline = time.monotonic() + 5
        while not (root / env["WAYLAND_DISPLAY"]).exists():
            if server.poll() is not None or time.monotonic() >= deadline:
                raise RuntimeError("rrwl did not start")
            time.sleep(0.03)
        args = [
            "vkcube",
            "--wsi",
            "xcb" if xwayland else "wayland",
            "--c",
            "120",
            "--suppress_popups",
        ]
        if xwayland:
            # Simulate a short-lived launcher followed by a new X client.
            args[:0] = [
                str(RRWL),
                "run",
                "--xwayland",
                "--",
                "sh",
                "-ec",
                'vkcube --wsi xcb --c 3 --suppress_popups && exec "$@"',
                "check-xcb",
            ]
        else:
            args[:0] = [str(RRWL), "run", "--"]
        cube = sp.Popen(args, env=env, cwd=root)
        samples = set()
        deadline = time.monotonic() + 12
        while cube.poll() is None and time.monotonic() < deadline:
            pixels = sp.check_output(
                [RRWL, "read", "/output/frame.rgba"], env=env, timeout=5
            )
            if len(pixels) != 1280 * 720 * 4:
                raise RuntimeError("unexpected frame size")
            red = pixels[::316]
            if len(set(red)) > 3:
                samples.add(red)
                if xwayland and len(samples) == 5:
                    ids = sp.check_output([RRWL, "ls", "/windows"], env=env, timeout=5)
                    if ids.split() != [b"1"]:
                        raise RuntimeError("Xwayland window changed between clients")
            time.sleep(0.08)
        if cube.wait(timeout=2) or len(samples) < 5:
            raise RuntimeError(
                f"vkcube exited with {cube.returncode}, {len(samples)} frames"
            )
        print("Vulkan readback passed with", len(samples), "distinct samples")
    finally:
        for process in (cube, server):
            if process and process.poll() is None:
                process.terminate()
                process.wait(timeout=5)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--xwayland", action="store_true", help="test XCB through rootful Xwayland"
    )
    args = parser.parse_args()
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    with tempfile.TemporaryDirectory() as folder:
        check(Path(folder), args.xwayland)
