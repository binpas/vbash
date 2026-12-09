#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail
cargo=$1
target=$2
shift 2
scratch=$(mktemp -d)
cleanup() {
    if [[ -n ${tone:-} ]]; then kill "$tone" 2>/dev/null || :; wait "$tone" 2>/dev/null || :; fi
    if [[ -n ${module:-} ]]; then pactl unload-module "$module" || :; fi
    rm -rf -- "$scratch"
}
trap cleanup EXIT
sink="vbash_test_${scratch##*.}"
module=$(pactl load-module module-null-sink "sink_name=$sink" "sink_properties=device.description=$sink")
gst-launch-1.0 -q videotestsrc num-buffers=120 ! x264enc ! mp4mux name=m ! filesink "location=$scratch/test.mp4" \
    audiotestsrc num-buffers=200 freq=100 ! audioconvert ! avenc_aac ! m.
gst-launch-1.0 -q videotestsrc num-buffers=90 pattern=ball ! video/x-raw,width=160,height=90,framerate=30/1 \
    ! x264enc key-int-max=15 bframes=2 ! mp4mux name=m ! filesink "location=$scratch/gop.mp4" \
    audiotestsrc num-buffers=150 freq=440 volume=0.5 ! audioconvert ! avenc_aac ! m.
gst-launch-1.0 -q audiotestsrc freq=440 volume=0.5 ! pulsesink "device=$sink" &
tone=$!
# pactl's language-independent identifiers are the sink name and monitor source name.
for ((attempt=0; attempt<100; attempt++)); do
    kill -0 "$tone"
    if pactl list short sources | awk -v source="$sink.monitor" '$2 == source && $NF == "RUNNING" { found = 1 } END { exit !found }'; then
        break
    fi
    # A null sink can remain IDLE until a client starts capturing its monitor.
    if pactl list short sinks | awk -v sink="$sink" '$2 == sink && $NF == "RUNNING" { found = 1 } END { exit !found }'; then
        break
    fi
    sleep 0.05
done
if (( attempt == 100 )); then echo 'Test tone did not reach the null sink' >&2; exit 1; fi
PULSE_SINK="$sink" VBASH_AUDIO_DEVICE="Monitor of $sink" VBASH_MEDIA_TEST_DIR="$scratch" \
    "$cargo" test --release --locked -p vbash-engine --target-dir "$target" --test media --test audio --test reader --test export "$@" \
    -- --ignored --test-threads=1
