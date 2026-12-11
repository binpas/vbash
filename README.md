# vbash

A modular video synthesizer for VJs. Drop modules onto a board, patch them together with cables, and play the result on a
projector, a second screen or a recording, in the spirit of LZX and other hardware video synths. Runs on Linux, Windows and
macOS.

![vbash playing the Rutt-Etra example](docs/screenshot.png)

- **Patch anything into anything sensible.** Cables carry full-resolution video (colour or greyscale) or one value per
  frame, so an LFO, the music's beat or a MIDI fader can drive any knob that has a CV jack.
- **A full set of modules.** Ramps, oscillators, shapes, noise, keyers, colourizers, feedback, frame delay, blur, text,
  3D models, a Rutt-Etra scan processor, VHS and CRT looks, and program families of ready-made generators, effects and
  mixers you can step through like presets.
- **Your media.** Arrange movies, stills and audio files on a four-lane Timeline, launch them from a Clip Bank, or patch
  in a live camera. Patch sound like any other signal.
- **Music-reactive.** Audio and Spectrum modules follow any input, including what the computer itself is playing.
- **Live control.** MIDI and OSC learn on every knob, eight scenes per patch with morphing between them, and OSC out.
- **Outputs.** Up to four output windows, each fullscreen on its own display, and recording to MP4 with sound.
- **Write your own modules.** A module is one WGSL shader file with a short header; save it and vbash reloads it while
  the patch keeps running. ISF and Shadertoy shaders import too.

## Install

Download the latest build from the repository's **Releases** page. Every build carries its own GStreamer, so there's
nothing else to install.

| System | File |
|---|---|
| Windows 10/11 (x64) | `vbash-VERSION-windows-x64-setup.exe` (installer), or the portable `vbash-VERSION-windows-x64.zip` |
| Linux (x86-64) | `vbash-VERSION-x86_64.AppImage`: `chmod +x` it and run it. The examples are in `vbash-VERSION-examples.zip`. |
| macOS (Apple silicon) | `vbash-VERSION-macos-arm64.dmg`: drag vbash to Applications. The app isn't notarized, so the first time, right-click it and choose **Open**. |

vbash renders with Vulkan, Metal or Direct3D 12. `vbash --check-media` reports whether every media plugin it needs is
present.

The Linux AppImage bundles GLib's SELinux library; you do not need to install SELinux to run vbash.

### Updates

Once a day, at startup, vbash looks for a newer release; when there is one, the status bar offers it. **Update and
Restart** downloads it, checks that it carries the vbash release signature, installs it over the running copy and starts
the new version, which reopens the patch. The installed Windows version, the AppImage and the macOS app update
themselves; the portable Windows zip and builds from source point you to the release page.

vbash never updates without being asked, and holds back while recording or while the patch has unsaved changes.
**Help ▸ Check for Updates…** checks right away; **Settings ▸ Check for Updates Automatically** turns the daily check off.

## Getting started

1. **File ▸ Open Example** opens a ready-made patch. `hello` is a good first look; `audio` reacts to music.
2. Add modules by clicking or dragging from the docked library, searching (**Ctrl+F**, then Enter), or right-clicking
   empty rack space. Drag a module by its title; the outline shows where the whole faceplate will land.
3. Patch from a shaded **OUTPUT** group to a signal input or to a knob's CV socket. Click a patched input to unplug it.
   Jack colours tell the signals apart:
   - **violet** mono: greyscale video, also used as a control voltage;
   - **cyan** rgb: colour video;
   - **yellow** control: one value per frame (LFOs, audio levels, MIDI, OSC);
   - **orange** audio: sound, which only connects to other audio jacks.
   Wire colors are distinct at each module regardless of signal type. **Wires** or **Ctrl+K** cycles full, 30% and hidden;
   you can still patch while the wires are hidden.
4. CV sockets sit with the knobs they modulate. The small **amt** knob controls how far, and in which direction, the
   signal pushes the main knob.
5. **Main Preview** shows the Output module's image. **Output** in the top bar opens the separate performance windows;
   choose a display in the module to use it fullscreen (**F** toggles fullscreen, **Escape** leaves it).
6. **Record** writes `vbash-DATE-TIME.mp4` to your Videos folder. Tick **From start** to rewind Timelines and active
   Clip Bank pads before recording. Patched Play gates still control playback.

Click a module to select it: the inspector on the right shows what it does, what's bound to it, and buttons to duplicate,
reset, collapse or delete it. Right-click a module for the same actions.

### Example patches

Open these from **File ▸ Open Example**. The clips and score are bundled; none of the examples need downloads.

| Patch | Try this |
|---|---|
| [Flight Studies](examples/flight-studies.vbash) | Scrub the eight-second edit. An LFO changes the radar overlay's lane rate independently of the title cards and score. Export the full Timeline to get an MP4. |
| [Night Signal](examples/night-signal.vbash) | Click **Columns 1–3** to launch matched clips in two Clip Banks. The Clock drives the overlay blend at 126 BPM. |
| [Dual Orbit](examples/dual-orbit.vbash) | Move the A/B crossfader between a Mandelbulb with rings and a Menger fly-through, or recall scenes 1–3 on the next bar at 112 BPM. |

![Flight Studies, an eight-second Timeline with an independently modulated radar overlay](docs/example-flight-studies.png)

![Night Signal, paired Clip Banks with a tempo-driven overlay](docs/example-night-signal.png)

![Dual Orbit, an equal-power crossfade between two fractal generators](docs/example-dual-orbit.png)

### Rack workspace

Faceplates snap to fixed-height rows. Taller windows show up to three full rows. Wheel over empty rack space, swipe
horizontally, or use the bottom scrollbar to reach modules farther right.

The controls fit on the faceplate without scrolling. Switches are dim when off and blue when on. **Displays** in the
toolbar or **View ▸ Module Displays** turns on faceplate previews and meters, off by default. Turning them off skips
module thumbnail rendering and GPU readback; it does not change the patch, Main Preview, performance outputs, or recordings.

The Library, Inspector, and Main Preview each have a pop-out and close button. Floating panes can be docked again;
use **View** to bring back a closed pane. Click a module in the floating library or use its search and press Enter to add it.

### Timeline

![A four-lane Timeline feeding the VHS Scan 3D patch](docs/timeline.png)

- Edit directly on the four lanes. Drop files or double-click an empty spot to insert there. **+ Clip** inserts at
  the lane cursor or playhead. Drag a clip to move it, including between lanes, or drag either edge to trim.
  Double-click a clip for source trims, speed, repeat, beat pinning, or lane opacity. Lane 1 is on top.
- **Snap** aligns either edge of a moving clip with nearby edges on any lane, the playhead, or loop marks.
  Hold **Shift** to bypass snapping. The vertical guide shows the alignment before you drop.
- Drag the playhead line or ruler to pause and scrub in Main Preview. Use **In** and **Out** to mark a loop,
  **Reset** to loop the entire timeline, or **Restart** to play from Loop In. Pause overrides a patched Play gate.
  Clips and loop marks are saved with the patch; the playhead and Play/Pause state are not.
- Patch **Out** for the composited picture and **Sound** for the lane mix. **End** pulses when the main playhead wraps.
- Each lane has a **Control** input. Unpatched, it follows the main playhead. Patched, it runs independently:
  `0` holds its frame and mutes its audio, `0.25` runs at half speed, `0.5` at normal speed, and `1` at double speed.
  These values multiply the module's **Speed** (up to 4× total). Pause stops all lanes; scrub and Restart align them again.
  **Status** sends the actual lane rate on the same scale (`0.5` at 1×), or zero in a gap or while paused.
  A colored marker shows a lane's independent playhead when it moves away from the main one.

Timeline replaces Media. Old Media and Movie modules open with their file in lane 1, keeping their loop marks
and cable connections. Timeline and Clip Bank decode ahead in the background and share a frame cache.
Old Timeline **Playing** cables load on **Status** (now a rate, not a gate). **Start** and **Clip** cables are removed.

#### Timeline editor

![Docked Timeline editor showing thumbnails, waveforms, and the playhead](docs/timeline-editor.png)

Click **Expand** on a Timeline to open the same editor at a larger scale. Use **Float** to move it to another
window, **Dock** to bring it back, or **View ▸ Timeline** to restore it after closing.

- Select a clip and press **S** to split it at the playhead or **Delete** to remove it. Each edit is one undo step.
- Scroll to zoom toward the pointer, use **Shift+scroll** to pan, or drag the range bar and its edges.
  The editor toolbar's **Fit** shows the entire timeline. In the expanded editor, switch to **Bars:Beats** for beat or bar snapping.
- **L** and **R** (or the arrow keys) step by one frame. **Space** plays or pauses. Thumbnails and waveforms appear as they decode.

#### Offline export

Choose **File ▸ Export…**, then select a Timeline, **Entire Timeline** or **Loop**, the resolution, and the frame
rate. Export steps through the patch one frame at a time instead of recording wall-clock playback. The selected
Timeline sets the duration. For an open-ended still, set a clip length or mark a Loop Out and export the loop.

The H.264 MP4 contains the unwarped main Output and AAC audio if its **Audio** jack is patched. Export starts
with a fresh patch snapshot; it does not change the live playhead, format, or feedback history. Live camera,
audio input, MIDI, and OSC use the values available during the render. Use **Cancel Export** in the status bar
or File menu to discard the unfinished movie without replacing an existing file.

### Sound

**Settings ▸ Audio Input** chooses what the Audio and Spectrum modules hear and what recordings carry:

- **System output**: whatever the computer is playing;
- **Output**: the patch's own sound, from the Output module's audio jack, which also plays through the speakers;
- any microphone or line input.

The meter in the status bar shows the input's level while something in the patch listens to it.

On Linux, patch monitoring requests a short playback buffer to reduce speaker lag after seeks and loop wraps.
Audio-device latency can still vary.

### MIDI, OSC and scenes

- Click **MIDI Learn**, click a knob (or a scene button, or Morph), then move a MIDI control or send an OSC message: the
  two are bound. Endless encoders can be switched to **Relative** while learning. Escape ends learning.
- OSC arrives on UDP port 9000 by default (**Settings ▸ OSC Port**). The MIDI and OSC modules turn notes, controllers and
  OSC addresses into control signals; OSC Out sends four control values to another app.
- **Scenes** save every knob. Click **Store**, then a number, to save; click a number to recall it. Recalls glide over the
  **Morph** time. **Q beat** or **Q bar** holds a recall until the next beat or bar of the tempo.

The status bar's MIDI and OSC lamps flash as messages arrive.

### Tempo, clips and projection

- The top bar keeps a **tempo**: tap **TAP** on the beat (two or more steady taps set the BPM, each tap moves the beat
  onto it), scroll the BPM to change it (Shift for fine steps), halve or double it, or press **SYNC** to start bar 1 now.
  The lamps show the beat of the bar. The **Clock** module turns it into triggers, gates and ramps; shaders read
  `vb_beats()` and `vb_bpm()`.
- A **Clip Bank** holds eight clips in one layer. Click a pad to launch its clip and again to restart it; right-click a
  pad to choose its file, Shift+right-click to clear it. **Columns** in the top bar launch the same pad in every Clip
  Bank; banks without a clip there keep playing. MIDI Learn binds TAP, the columns, each pad and Stop.
- The **A/B Mixer** stacks two layers on each of two buses, with opacity and blend modes, and crossfades between them.
- An Output's **Warp ▸ Edit** shows the image's four corners in its output window: drag them to map the image onto a
  projection surface. **Reset** puts them back. Recordings and the Main Preview stay unwarped.

![A/B Mixer crossfading a generator and Clip Bank patch](docs/ab-mixer.png)

### Keyboard shortcuts

On macOS, use Cmd where this says Ctrl. **Help ▸ Keyboard Shortcuts** lists them all.

| Keys | Action |
|---|---|
| Ctrl+N / Ctrl+O / Ctrl+S / Ctrl+Shift+S | New, open, save, save as |
| Ctrl+Z / Ctrl+Shift+Z | Undo, redo |
| Ctrl+F | Find a module to add |
| Ctrl+D / Delete / Ctrl+M | Duplicate, delete, collapse the selected module |
| Ctrl+1…8 / Ctrl+Shift+1…8 | Recall, store a scene |
| Ctrl+T / Alt+1…8 | Tap the tempo, launch a clip column |
| Ctrl+R / Ctrl+Shift+R | Start or stop recording, toggle From start |
| Ctrl+K | Cycle wires: full, 30%, hidden |
| Ctrl+Shift+O | Output windows on or off |
| Ctrl+L | MIDI learn |
| Ctrl+B / Ctrl+I | Show or hide the library, the inspector |

## Writing modules

Put `.wgsl` files in vbash's modules folder:

| System | Folder |
|---|---|
| Linux | `~/.config/vbash/modules` |
| Windows | `%APPDATA%\vbash\modules` |
| macOS | `~/Library/Application Support/vbash/modules` |

New modules appear in the library, and saving a file updates every copy in the patch at once. If a save breaks the
shader, the module shows the compiler's message with the line number and keeps running the last version that worked.

A module is a header of `//!` lines in TOML, then a `render` function:

```wgsl
//! id = "stripes"
//! name = "Stripes"
//! category = "generator"
//! description = "Stripes that drift sideways. Patch a signal into Bend to warp them."
//! [[inputs]]
//! name = "bend"
//! kind = "mono"
//! default = 0
//! [[params]]
//! name = "count"
//! label = "Count"
//! min = 1
//! max = 64
//! default = 8
//! scale = "log"
//! cv = true
//! [[params]]
//! name = "speed"
//! label = "Speed"
//! min = -2
//! max = 2
//! default = 0.2
//! [[outputs]]
//! name = "out"
//! kind = "mono"

fn render(uv: vec2f) -> Out {
    let x = uv.x + 0.1 * in_bend(uv) + vb_time() * p_speed(uv);
    var o: Out;
    o.out = step(0.5, fract(x * p_count(uv)));
    return o;
}
```

- `uv` runs from 0,0 at the top left to 1,1 at the bottom right.
- Each input `name` becomes `in_name(uv)` (a float for mono, a `vec3f` for rgb) and `patched_name()`.
- Each param becomes `p_name(uv)`. With `cv = true` it gets a CV jack, and `p_name` already includes what's patched into
  it.
- `vb_time()`, `vb_beats()`, `vb_bpm()`, `vb_aspect()`, `vb_resolution()`, `vb_frame()` and `luma(rgb)` are always there.
  `history = { output = "out", frames = 1 }` adds `history(k, uv)` for feedback; `audio = true` adds the music:
  `audio_level()`, `audio_low()`, `audio_beat()`, `audio_spectrum(f)` and more. `fader = "name"` draws a continuous param
  as an A/B crossfader between two buses: the inputs alternate between bus A and bus B, and params named
  `<anything>_<input>` sit beside their input.
- Categories: `source`, `generator`, `processor`, `color`, `key`, `feedback`, `control`, `output`.

The built-in modules in [`crates/engine/modules`](crates/engine/modules) are worked examples of everything the header can
do, including line-drawing geometry modules and program families.

**ISF and Shadertoy.** Single-pass ISF shaders (`.fs`) and Shadertoy shaders (`.glsl`) in the same folder are imported:
ISF inputs become knobs and jacks. Each Shadertoy `iChannelN` the shader reads becomes an input `chN`; a line
`// vbash: audio iChannelN` makes that channel the music instead.

## Building from source

You need a recent stable Rust toolchain and GStreamer 1.x with its development files. On Ubuntu 24.04,
[`packaging/linux/install-build-deps.sh`](packaging/linux/install-build-deps.sh) installs everything; other systems need
the equivalent GStreamer (base, good, bad, ugly, libav), X11/xkbcommon, fontconfig and ALSA packages.

```sh
make          # build/vbash, plus build/vbash-linux-x64.tar.gz with the examples
make test     # every crate's tests; the GPU tests need a Vulkan driver (Mesa's lavapipe works)
./build/vbash examples/hello.vbash
```

On Linux, `make smoke` captures an isolated Xvfb screenshot (Python Xlib and ImageMagick). `make test-media`
generates fixtures and routes playback to a temporary PulseAudio/PipeWire null sink; `make test-reader` runs only the
media reader tests, which need no sound server.

Installers are built by [`.github/workflows/build.yml`](.github/workflows/build.yml) with the scripts in
[`packaging`](packaging).

## License

vbash is free software under the [GNU General Public License, version 3](LICENSE) only. The bundled ISF shaders in
[`crates/engine/modules/isf`](crates/engine/modules/isf) are under the MIT license; see their [README](crates/engine/modules/isf/README.md).
