#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Runs the engine tests that need generated media: `test-media.sh [--reader] CARGO TARGET_DIR [CARGO TEST ARGS...]`.
# Without --reader it also needs a PulseAudio or PipeWire session and plays a tone into a null sink for the audio and
# recording tests. With --reader it generates only gop.mp4 and runs only the reader tests, which touch no sound server.
set -euo pipefail
reader=false
if [[ ${1:-} == --reader ]]; then reader=true; shift; fi
cargo=$1
target=$2
shift 2

need() {
    local missing=()
    for tool; do command -v "$tool" >/dev/null || missing+=("$tool"); done
    if (( ${#missing[@]} )); then echo "test-media: not installed: ${missing[*]}" >&2; exit 1; fi
}
if $reader; then need gst-launch-1.0; else need ffmpeg ffprobe gst-discoverer-1.0 gst-launch-1.0 pactl; fi

scratch=$(mktemp -d)
cleanup() {
    if [[ -n ${tone:-} ]]; then kill "$tone" 2>/dev/null || :; wait "$tone" 2>/dev/null || :; fi
    if [[ -n ${module:-} ]]; then pactl unload-module "$module" || :; fi
    rm -rf -- "$scratch"
}
trap cleanup EXIT

gst-launch-1.0 -q videotestsrc num-buffers=90 pattern=ball ! video/x-raw,width=160,height=90,framerate=30/1 \
    ! x264enc key-int-max=15 bframes=2 ! mp4mux name=m ! filesink "location=$scratch/gop.mp4" \
    audiotestsrc num-buffers=150 freq=440 volume=0.5 ! audioconvert ! avenc_aac ! m.

if $reader; then
    VBASH_MEDIA_TEST_DIR="$scratch" \
        "$cargo" test --release --locked -p vbash-engine --target-dir "$target" --test reader "$@" -- --ignored --test-threads=1
    exit
fi

gst-launch-1.0 -q videotestsrc num-buffers=120 ! x264enc ! mp4mux name=m ! filesink "location=$scratch/test.mp4" \
    audiotestsrc num-buffers=200 freq=100 ! audioconvert ! avenc_aac ! m.
sink="vbash_test_${scratch##*.}"
module=$(pactl load-module module-null-sink "sink_name=$sink" "sink_properties=device.description=$sink")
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
