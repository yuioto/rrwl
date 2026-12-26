"""Time raw frame delivery from a running rrwl instance (standard library only)."""

import argparse
import json
import os
import socket
import statistics
import struct
import time
from itertools import pairwise
from pathlib import Path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--frames", type=int, default=120)
    parser.add_argument("--fps", type=int, default=30)
    parser.add_argument("--path", default="/output/frame.rgba")
    args = parser.parse_args()
    if args.frames < 2:
        parser.error("need at least two frames")
    name = "rrwl"
    if "RRWL_INSTANCE" in os.environ:
        name += "-" + os.environ["RRWL_INSTANCE"]
    address = os.environ.get("RRWL_SOCKET")
    if not address:
        address = str(Path(os.environ["XDG_RUNTIME_DIR"]) / name / "control.sock")
    request = {"op": "stream", "path": args.path, "fps": args.fps}
    with socket.socket(socket.AF_UNIX) as sock:
        sock.settimeout(6)
        sock.connect(address)
        sock.sendall((json.dumps(request) + "\n").encode())
        times = []
        with sock.makefile("rb") as stream:
            for i in range(args.frames):
                status, length = struct.unpack(">BI", stream.read(5))
                if length > 4096 * 4096 * 4 + 24:
                    raise ValueError("oversized frame")
                data = stream.read(length)
                if status:
                    raise RuntimeError(data.decode())
                times.append(time.monotonic())
                w, h, seq, _ = struct.unpack(">IIQQ", data[:24])
                if len(data) != w * h * 4 + 24 or seq != i:
                    raise ValueError("invalid frame")
        intervals = [1000 * (b - a) for a, b in pairwise(times)]
        fps = 1000 / statistics.mean(intervals)
        print(
            f"{w}x{h} {len(times)} frames, {fps:.2f} fps, "
            f"median {statistics.median(intervals):.2f} ms, max {max(intervals):.2f} ms"
        )


if __name__ == "__main__":
    main()
