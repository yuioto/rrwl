#!/usr/bin/env bash
# Exercise a real software Wayland client without accessing a desktop display.
set -euo pipefail
cd "$(dirname "$0")/.."
rrwl=target/release/rrwl
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
export RRWL_INSTANCE=video RRWL_LAYOUT=fullscreen WAYLAND_DISPLAY=wayland-rrwl-video
unset DISPLAY WAYLAND_SOCKET RRWL_SOCKET RRWL_9P_SOCKET
player=
server=
cleanup() {
    for pid in "${player:-}" "${server:-}"; do
        if [[ -n "$pid" ]]; then
            kill "$pid" 2>/dev/null || true
            wait "$pid" || true
        fi
    done
    rm -rf -- "${XDG_RUNTIME_DIR:?}"
}
trap cleanup EXIT
ffmpeg -nostdin -loglevel error -f lavfi -i testsrc2=size=1280x720:rate=60 \
    -t 4 -c:v mpeg4 -q:v 4 "$XDG_RUNTIME_DIR/test.mkv"
"$rrwl" serve 1280 720 &
server=$!
for _ in {1..100}; do
    [[ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]] && break
    sleep 0.05
done
timeout -k 1 30 mpv --no-config --no-audio --vo=wlshm --geometry=1280x720 \
    --loop-file=inf --really-quiet "$XDG_RUNTIME_DIR/test.mkv" &
player=$!
for _ in {1..100}; do
    if "$rrwl" read /windows/1/info 2>/dev/null | grep -q '"mapped":true'; then break; fi
    sleep 0.05
done
"$rrwl" read /windows/1/info
echo
"$rrwl" stream /output/frame.rgba 30 |
    ffmpeg -nostdin -loglevel error -f rawvideo -pix_fmt rgba -video_size 1280x720 \
        -i pipe:0 -frames:v 30 -f framemd5 - |
    awk -F, '/^0,/ {seen[$6]=1; frames++} END {
        print length(seen), "distinct frames out of", frames
        if (frames != 30 || length(seen) < 2) exit 1
    }'
python3 scripts/bench.py --fps 30
python3 scripts/bench.py --fps 60 --path /windows/1/frame.rgba
"$rrwl" write /windows/1/ctl close
wait "$player"
player=
"$rrwl" write /ctl quit
wait "$server"
server=
