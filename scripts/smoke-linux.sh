#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail
cd "$(dirname "$0")/.."
patch=${1:-examples/structure-gen.vbash}
image=${2:-build/smoke.png}
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
mkdir -m 700 "$scratch"/{home,config,cache,runtime}
env -u WAYLAND_DISPLAY HOME="$scratch/home" XDG_CONFIG_HOME="$scratch/config" \
    XDG_CACHE_HOME="$scratch/cache" XDG_RUNTIME_DIR="$scratch/runtime" \
    GST_REGISTRY="$scratch/gstreamer.bin" PULSE_SERVER="unix:$scratch/no-audio" \
    PULSE_SINK=vbash_smoke_disabled xvfb-run -a -s '-screen 0 1600x1000x24' python3 - "$patch" "$image" <<'PY'
import subprocess
import sys
import time
from Xlib import X, display

root = display.Display().screen().root
with subprocess.Popen(["./build/vbash", sys.argv[1]]) as app:
    try:
        for _ in range(150):
            if app.poll() is not None:
                sys.exit(f"vbash exited before opening its window: {app.returncode}")
            for window in root.query_tree().children:
                if (window.get_wm_name() or "").startswith("vbash") and window.get_attributes().map_state == X.IsViewable:
                    pixels = window.get_image(0, 0, 64, 64, X.ZPixmap, 0xffffffff)
                    data = pixels.data
                    # Distinct 4-byte pixels: a window cleared to one colour has one.
                    if len({data[i:i + 4] for i in range(0, len(data), 4)}) > 8:
                        subprocess.run(["import", "-window", "root", sys.argv[2]], check=True)
                        sys.exit(0)
            time.sleep(0.1)
        sys.exit("vbash did not draw a window")
    finally:
        if app.poll() is None:
            app.terminate()
            try:
                app.wait(timeout=3)
            except subprocess.TimeoutExpired:
                app.kill()
PY
