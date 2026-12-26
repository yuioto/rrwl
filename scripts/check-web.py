#!/usr/bin/env python3
"""Run a local, interactive Chrome page on an isolated rrwl seat."""

import json
import os
import subprocess as sp
import tempfile
import time
from pathlib import Path

RRWL = Path(os.getenv("RRWL_BIN", "target/release/rrwl")).resolve()
CHROME = os.getenv("CHROME", "google-chrome-stable")
HTML = """<!doctype html><title>Ready</title>
<style>html{background:rgb(17,115,83)}</style>
<script>
onclick = () => {
  document.title='Clicked';
  document.documentElement.style.background='rgb(195,58,33)';
};
onkeydown = e => {document.title=e.code};
</script>"""


def check(root):
    env = dict(
        os.environ,
        XDG_RUNTIME_DIR=str(root),
        RRWL_INSTANCE="web",
        RRWL_LAYOUT="fullscreen",
        WAYLAND_DISPLAY="wayland-rrwl-web",
    )
    for key in ("DISPLAY", "WAYLAND_SOCKET", "RRWL_SOCKET", "RRWL_9P_SOCKET"):
        env.pop(key, None)
    page = root / "test.html"
    page.write_text(HTML)
    server = sp.Popen([RRWL, "serve", "1280", "720"], env=env)
    chrome = None

    def command(*args):
        return sp.check_output([RRWL, *args], env=env, timeout=5)

    def wait_for(condition, description):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if server.poll() is not None or (chrome and chrome.poll() is not None):
                raise RuntimeError("an application exited during " + description)
            if condition():
                return
            time.sleep(0.05)
        raise TimeoutError(description)

    def matches(title, color):
        if b"1" not in command("ls", "/windows").split():
            return False
        info = json.loads(command("read", "/windows/1/info"))
        if not info["mapped"] or title not in info["title"]:
            return False
        pixels = command("read", "/windows/1/frame.rgba")
        offset = (360 * 1280 + 640) * 4
        return len(pixels) == 1280 * 720 * 4 and pixels[offset : offset + 4] == bytes(
            (*color, 255)
        )

    try:
        wait_for(lambda: (root / env["WAYLAND_DISPLAY"]).exists(), "server startup")
        chrome = sp.Popen(
            [
                CHROME,
                "--ozone-platform=wayland",
                "--disable-gpu",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--disable-sync",
                "--disable-extensions",
                "--password-store=basic",
                f"--user-data-dir={root}/chrome",
                "--app=" + page.as_uri(),
            ],
            env=env,
        )
        wait_for(lambda: matches("Ready", (17, 115, 83)), "first frame")
        for cmd in ("motion 640 360", "button 272 down", "button 272 up"):
            command("write", "/windows/1/input", cmd)
        wait_for(lambda: matches("Clicked", (195, 58, 33)), "pointer click")
        for cmd in ("key 30 down", "key 30 up"):
            command("write", "/windows/1/input", cmd)
        wait_for(lambda: matches("KeyA", (195, 58, 33)), "keyboard input")
        print("Chrome frame, click, repaint and keyboard passed at 1280x720")
    finally:
        for process in (chrome, server):
            if process and process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=7)
                except sp.TimeoutExpired:
                    process.kill()
                    process.wait()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        check(Path(directory))
